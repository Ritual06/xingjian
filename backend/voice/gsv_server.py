"""云笺 · 知更鸟语音服务（GPT-SoVITS v2ProPlus，GPU）。

只监听 127.0.0.1，由云笺按需拉起、随云笺退出。接口：
  GET  /health   → {"ready", "loaded", "speaking", "vramMiB", "error"}
  POST /speak    {"text": str, "volume": 0..1}  → 立即返回；后台逐句合成、边合成边播放
  POST /stop     打断当前播报（立刻静音）
  GET  /status   → {"speaking": bool}
  POST /unload   释放显存（下次说话自动重新加载）

省显存：中文 BERT 跑在 CPU；HuBERT 只在启动时提取一次参考音色，之后移出显存；
闲置超过 --idle-unload 秒自动卸载。加载前检查空闲显存，不够就拒绝（云笺退回别的语音）。
本进程禁止联网：代理指向不存在的端口，HuggingFace 离线。
"""
from __future__ import annotations

import argparse
import json
import os
import queue
import re
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

os.environ.update({
    "HTTP_PROXY": "http://127.0.0.1:9", "HTTPS_PROXY": "http://127.0.0.1:9",
    "HF_HUB_OFFLINE": "1", "TRANSFORMERS_OFFLINE": "1", "TOKENIZERS_PARALLELISM": "false",
    # 英文发音用的 nltk 数据放在本地，g2p_en 不会再去联网下载
    "NLTK_DATA": str(Path(__file__).resolve().parent / "nltk_data"),
})

ROOT = Path(__file__).resolve().parent
SRC = ROOT / "src" / "GPT-SoVITS-main"
VOICE = ROOT / "voices" / "知更鸟" / "v2ProPlus" / "知更鸟"
REF_DIR = VOICE / "reference_audios" / "中文" / "emotions"

os.chdir(SRC)
sys.path[:0] = [str(SRC), str(SRC / "GPT_SoVITS")]
for s in (sys.stdout, sys.stderr):
    try:
        s.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass

import numpy as np  # noqa: E402
import torch  # noqa: E402

# 只说中文（偶尔夹英文词）：不用通用语言检测（它要另下模型）
from text.LangSegmenter import langsegmenter as _ls  # noqa: E402


def _zh_en_split(text, default_lang=""):
    out = []
    for part in re.split(r"([A-Za-z][A-Za-z' ]*[A-Za-z]|[A-Za-z])", text):
        if not part:
            continue
        lang = "en" if re.fullmatch(r"[A-Za-z' ]+", part) else (default_lang or "zh")
        if out and out[-1]["lang"] == lang:
            out[-1]["text"] += part
        else:
            out.append({"lang": lang, "text": part})
    return out


_ls.LangSegmenter.getTexts = staticmethod(_zh_en_split)

from TTS_infer_pack.TTS import TTS, TTS_Config  # noqa: E402
from TTS_infer_pack import TextPreprocessor as _tp  # noqa: E402


def _bert_on_cpu(self, text, word2ph):
    """BERT 在 CPU 上跑（fp32），结果再交回原流程搬上 GPU"""
    with torch.no_grad():
        inputs = self.tokenizer(text, return_tensors="pt")
        res = self.bert_model(**inputs, output_hidden_states=True)
        res = torch.cat(res["hidden_states"][-3:-2], -1)[0][1:-1]
    feats = [res[i].repeat(word2ph[i], 1) for i in range(len(word2ph))]
    return torch.cat(feats, dim=0).T


_tp.TextPreprocessor.get_bert_feature = _bert_on_cpu


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, file=sys.stderr, flush=True)


# ------------------------------------------------------------------ 引擎
class Engine:
    NEED_FREE_MIB = 2200  # 加载前要求的空闲显存

    def __init__(self, idle_unload: int):
        self.tts: TTS | None = None
        self.caches: dict[str, dict] = {}
        self.lock = threading.RLock()
        self.idle_unload = idle_unload
        self.last_used = time.time()
        self.error = ""

    def refs(self):
        out = {}
        for p in REF_DIR.glob("*.wav"):
            tag = p.stem.split("】", 1)[0].lstrip("【")
            out[tag] = (p, p.stem.split("】", 1)[1])
        return out

    def load(self):
        with self.lock:
            if self.tts is not None:
                return
            free, total = torch.cuda.mem_get_info()
            if free / 2**20 < self.NEED_FREE_MIB:
                self.error = f"空闲显存 {free / 2**20:.0f} MiB，低于 {self.NEED_FREE_MIB} MiB，暂不加载"
                raise RuntimeError(self.error)
            t = time.time()
            cfg = TTS_Config({"custom": {
                "device": "cuda", "is_half": True, "version": "v2ProPlus",
                "t2s_weights_path": str(VOICE / "知更鸟-e10.ckpt"),
                "vits_weights_path": str(VOICE / "知更鸟_e10_s210.pth"),
                "bert_base_path": "GPT_SoVITS/pretrained_models/chinese-roberta-wwm-ext-large",
                "cnhuhbert_base_path": "GPT_SoVITS/pretrained_models/chinese-hubert-base",
            }})
            tts = TTS(cfg)
            # BERT → CPU fp32
            tts.bert_model = tts.bert_model.float().to("cpu")
            tts.text_preprocessor.bert_model = tts.bert_model
            # 预先提取两种语气的参考音色并缓存，然后 HuBERT 移出显存
            refs = self.refs()
            self.caches = {}
            for tag in ("开心", "中立"):
                if tag in refs:
                    p, _ = refs[tag]
                    tts.set_ref_audio(str(p))
                    self.caches[tag] = dict(tts.prompt_cache)
            tts.cnhuhbert_model = tts.cnhuhbert_model.to("cpu")
            torch.cuda.empty_cache()
            self.tts = tts
            self.error = ""
            log(f"加载完成 {time.time() - t:.1f}s，显存 {torch.cuda.memory_allocated() / 2**20:.0f} MiB")
            # 预热：首句会编译计算核、载入词典，提前消化
            t = time.time()
            for _ in self.synth("嗯，我在。", "开心"):
                pass
            log(f"预热完成 {time.time() - t:.1f}s")

    def unload(self):
        with self.lock:
            if self.tts is None:
                return
            self.tts = None
            self.caches = {}
            import gc
            gc.collect()
            torch.cuda.empty_cache()
            log("已卸载，显存已释放")

    def synth(self, text: str, tag: str):
        """逐段产出 (sr, int16 音频)"""
        tts = self.tts
        assert tts is not None
        refs = self.refs()
        tag = tag if tag in self.caches else next(iter(self.caches))
        p, prompt_text = refs[tag]
        tts.prompt_cache.update(self.caches[tag])
        self.last_used = time.time()
        for sr, audio in tts.run({
            "text": text, "text_lang": "all_zh",
            "ref_audio_path": str(p), "prompt_text": prompt_text, "prompt_lang": "all_zh",
            "top_k": 15, "top_p": 1.0, "temperature": 1.0,
            "text_split_method": "cut5", "batch_size": 1, "speed_factor": 1.0,
            "parallel_infer": True, "repetition_penalty": 1.35,
            "return_fragment": True,
        }):
            yield sr, audio
        self.last_used = time.time()

    def vram(self) -> int:
        return int(torch.cuda.memory_allocated() / 2**20) if self.tts is not None else 0


def normalize_for_tts(text: str) -> str:
    """只影响「念出来的版本」：GPT-SoVITS 中文前端处理不了波浪号、表情等，
    读到「～」附近会提前收尾、吞掉后半句。"""
    t = re.sub(r"[～~〜]+", "，", text)
    t = re.sub(r"(…+|\.{3,}|。{2,})", "，", t)
    t = re.sub(r"[\U0001F000-\U0001FAFF☀-➿️‍]", "", t)  # 表情
    t = re.sub(r"([！？!?])[！？!?]+", r"\1", t)
    t = re.sub(r"[，,]{2,}", "，", t)
    t = re.sub(r"[，,]([。！？!?])", r"\1", t)
    return t.strip("，, ")


def split_sentences(text: str) -> list[str]:
    """按句末标点切句，标点留在句尾；太短的碎句并到前一句"""
    parts = re.findall(r"[^。！？!?；;\n]+[。！？!?；;]*|[。！？!?；;]+", text)
    out: list[str] = []
    for p in (s.strip() for s in parts):
        if not p:
            continue
        if out and len(re.sub(r"\W", "", p)) < 2:
            out[-1] += p
        else:
            out.append(p)
    return out or [text]


def strip_latin(text: str) -> str:
    """去掉英文单词（缺英文发音包时的兜底），顺手收拾多余空格"""
    return re.sub(r"\s{2,}", " ", re.sub(r"[A-Za-z][A-Za-z' ]*", "", text)).strip()


# ------------------------------------------------------------------ 播放
class Speaker:
    """一个播报会话：合成线程往队列里放音频块，播放线程边收边播。新会话会打断旧会话。"""

    def __init__(self, engine: Engine):
        self.engine = engine
        self.gen = 0
        self.speaking = False
        self.lock = threading.Lock()

    def stop(self):
        with self.lock:
            self.gen += 1
            self.speaking = False
            stream, self.stream = getattr(self, "stream", None), None
        if stream is not None:
            try:
                stream.abort()  # 立刻静音，丢掉缓冲里还没播的
            except Exception:
                pass
        if self.engine.tts is not None:
            self.engine.tts.stop_flag = True

    def speak(self, text: str, volume: float):
        text = normalize_for_tts(text) or text
        self.stop()
        with self.lock:
            self.gen += 1
            my = self.gen
            self.speaking = True
        tag = "中立" if re.search(r"抱歉|没找到|没能|失败|出错|不行|没办|对不起", text) else "开心"
        q: queue.Queue = queue.Queue(maxsize=8)

        def produce():
            try:
                self.engine.load()
                # 逐句合成：一句出错不连累后面；出错的句子去掉英文再试一次，保证中文部分说完
                for sentence in split_sentences(text):
                    if my != self.gen:
                        break
                    for attempt in (sentence, strip_latin(sentence)):
                        if not attempt.strip():
                            break
                        try:
                            with self.engine.lock:
                                for sr, audio in self.engine.synth(attempt, tag):
                                    if my != self.gen:
                                        break
                                    q.put((sr, audio))
                            break
                        except Exception as e:  # noqa: BLE001
                            log(f"这一句合成失败（{e}），{'去掉英文重试' if attempt == sentence else '跳过'}：{attempt[:20]}")
            except Exception as e:  # noqa: BLE001
                log("合成失败：", e)
            finally:
                q.put(None)

        t0 = time.time()

        def play():
            """整次播报只开一个输出流，块与块无缝衔接（旧做法每块开关一次声卡，会有空隙和咔哒声）"""
            import sounddevice as sd
            stream = None
            played: list[np.ndarray] = []
            underruns = 0
            waits: list[float] = []
            sr = 32000
            try:
                while True:
                    tw = time.time()
                    item = q.get()
                    waited = time.time() - tw
                    if item is None or my != self.gen:
                        break
                    sr, audio = item
                    data = np.clip(audio.astype(np.float32) / 32768.0 * volume, -1, 1).reshape(-1, 1)
                    if stream is None:
                        log(f"开口延迟 {time.time() - t0:.2f}s：{text[:20]}")
                        stream = sd.OutputStream(samplerate=sr, channels=1, dtype="float32", latency="high")
                        with self.lock:
                            if my != self.gen:
                                break
                            self.stream = stream
                        stream.start()
                    elif waited > 0.05:
                        waits.append(waited)  # 播放端空等下一块：合成跟不上
                    played.append(data)
                    if stream.write(data):
                        underruns += 1  # 声卡缓冲被播空
                # 等缓冲里的尾巴播完
                if stream is not None and my == self.gen:
                    stream.write(np.zeros((int(sr * 0.15), 1), dtype=np.float32))
                    stream.stop()
            except Exception as e:  # noqa: BLE001
                if my == self.gen:
                    log("播放出错：", e)
            finally:
                if stream is not None:
                    try:
                        stream.close()
                    except Exception:
                        pass
                with self.lock:
                    if my == self.gen:
                        self.speaking = False
                        self.stream = None
                if played:
                    total = sum(len(p) for p in played) / sr
                    log(f"播放完毕 {total:.1f}s，{len(played)} 块，欠载 {underruns} 次，空等 {len(waits)} 次"
                        + (f"（最长 {max(waits):.2f}s）" if waits else ""))
                    try:
                        import wave
                        pcm = (np.concatenate(played)[:, 0] * 32767).astype("<i2")
                        with wave.open(str(ROOT / "last.wav"), "wb") as w:
                            w.setnchannels(1); w.setsampwidth(2); w.setframerate(sr)
                            w.writeframes(pcm.tobytes())
                    except Exception:
                        pass

        threading.Thread(target=produce, daemon=True).start()
        threading.Thread(target=play, daemon=True).start()


# ------------------------------------------------------------------ HTTP
ENGINE: Engine
SPEAKER: Speaker


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):  # 安静
        pass

    def _json(self, code: int, obj: dict):
        body = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _body(self) -> dict:
        n = int(self.headers.get("Content-Length") or 0)
        if not n:
            return {}
        try:
            return json.loads(self.rfile.read(n).decode("utf-8"))
        except Exception:
            return {}

    def do_GET(self):
        if self.path == "/health":
            self._json(200, {"ready": True, "loaded": ENGINE.tts is not None, "speaking": SPEAKER.speaking,
                             "vramMiB": ENGINE.vram(), "error": ENGINE.error})
        elif self.path == "/status":
            self._json(200, {"speaking": SPEAKER.speaking})
        else:
            self._json(404, {"error": "not found"})

    def do_POST(self):
        if self.path == "/speak":
            b = self._body()
            text = str(b.get("text", "")).strip()[:300]
            volume = float(b.get("volume", 1.0))
            if not text:
                return self._json(400, {"started": False, "reason": "没有可播报的文本"})
            if ENGINE.tts is None:
                free = torch.cuda.mem_get_info()[0] / 2**20
                if free < Engine.NEED_FREE_MIB:
                    return self._json(503, {"started": False, "reason": f"显存不足（空闲 {free:.0f} MiB）"})
            SPEAKER.speak(text, max(0.0, min(volume, 1.0)))
            self._json(200, {"started": True, "reason": ""})
        elif self.path == "/stop":
            SPEAKER.stop()
            self._json(200, {"stopped": True})
        elif self.path == "/unload":
            SPEAKER.stop()
            ENGINE.unload()
            self._json(200, {"unloaded": True})
        else:
            self._json(404, {"error": "not found"})


def idle_watch():
    if ENGINE.idle_unload <= 0:
        return  # 常驻：只在云笺进游戏模式时由 /unload 释放
    while True:
        time.sleep(15)
        if ENGINE.tts is not None and not SPEAKER.speaking and time.time() - ENGINE.last_used > ENGINE.idle_unload:
            log(f"闲置超过 {ENGINE.idle_unload}s，卸载")
            ENGINE.unload()


def main():
    global ENGINE, SPEAKER
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=9881)
    ap.add_argument("--idle-unload", type=int, default=0, help="闲置多少秒后卸载；0 = 常驻")
    ap.add_argument("--no-preload", action="store_true")
    args = ap.parse_args()
    ENGINE = Engine(args.idle_unload)
    SPEAKER = Speaker(ENGINE)
    srv = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    threading.Thread(target=idle_watch, daemon=True).start()
    if not args.no_preload:
        def preload():
            try:
                ENGINE.load()
            except Exception as e:  # noqa: BLE001
                log("预加载失败：", e)
                return
            # 热身：静默合成一句、不播放。第一次合成要初始化显卡算子与参考音频特征，
            # 不在这里先走一遍，用户听到的第一句就要多等好几秒
            try:
                t0 = time.time()
                for _sr, _audio in ENGINE.synth("嗯，我在呢。", "neutral"):
                    pass
                log(f"热身完成，用时 {time.time() - t0:.1f}s")
            except Exception as e:  # noqa: BLE001
                log("热身失败（不影响使用）：", e)
        threading.Thread(target=preload, daemon=True).start()
    log(f"监听 127.0.0.1:{args.port}")
    srv.serve_forever()


if __name__ == "__main__":
    main()
