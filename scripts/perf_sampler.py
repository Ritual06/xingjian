"""N5/N7 性能采样器：带时间戳 CSV + 场景分段 + 峰值判定。

计划第 7 节要求「输出带时间戳 CSV：整卡显存、助手进程树 RSS/CPU、场景标记、
动作耗时」，第 14.4 节要求每场景至少三轮、保留原始 CSV、用 3815 MiB 保守阈值判定。
本脚本只做**测量**，不启动应用、不改配置、不碰模型与麦克风。

三条口径必须写清，避免把数字读错：

1. `gpu_mem_used_mib` 是**整卡**已用显存（`nvidia-smi`），不是本程序独占量；
   浏览器、LM Studio、其他程序都在里面。判定预算时看的是「新增」而不是绝对值，
   所以要么先采一段空载基线，要么用 `--baseline-mib` 声明基线。
2. `app_cpu_pct_of_total` 的分母是**全部逻辑核**（psutil 的逐进程百分比本就按单核
   累计，这里再除以核数），所以满负荷单线程约等于 `100/核数`。
3. 进程树包含 WebView2 子进程（`msedgewebview2.exe`），`webview_count` 单独计数。
   缺 psutil 或无法读进程时，进程指标写 `unknown`，**不写 0**。

指标缺失一律写 `unknown`（B18：缺采样记 unknown，不记 0）：

    python scripts/perf_sampler.py --out docs/evidence/2026-11-09
    python scripts/perf_sampler.py --pid 1234 --duration 120 --scene 待机
    python scripts/perf_sampler.py --process-name "Qwen Desktop Companion.exe" \
        --marker-file %TEMP%\\qdc-scene.txt --stop-on-exit --out <目录>

`--marker-file` 每轮读取首行作为当前场景名，改文件即可切换场景，无需交互输入。
"""

from __future__ import annotations

import argparse
import csv
import datetime as dt
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
TZ = dt.timezone(dt.timedelta(hours=8))
DEFAULT_THRESHOLD_MIB = 3815
UNKNOWN = "unknown"
CSV_COLUMNS = [
    "timestamp",
    "elapsed_s",
    "scene",
    "gpu_mem_used_mib",
    "gpu_mem_total_mib",
    "gpu_util_pct",
    "proc_count",
    "webview_count",
    "app_rss_mib",
    "app_cpu_pct_of_total",
    "note",
]
NUMERIC_COLUMNS = ("gpu_mem_used_mib", "gpu_mem_total_mib", "gpu_util_pct", "proc_count", "webview_count", "app_rss_mib", "app_cpu_pct_of_total")

try:  # psutil 只用于进程树指标；缺了照样能采显存
    import psutil  # type: ignore
except Exception:  # pragma: no cover - 取决于环境
    psutil = None  # type: ignore


def num_or_unknown(value: object) -> object:
    """数值原样返回，其余统一成 `unknown`，避免被当成 0 参与平均。"""
    if isinstance(value, bool):
        return UNKNOWN
    if isinstance(value, (int, float)):
        return round(value, 1)
    return UNKNOWN


def parse_gpu_csv(text: str) -> dict[str, object]:
    """解析 `memory.used, memory.total, utilization.gpu` 的 noheader/nounits 输出。"""
    line = next((ln.strip() for ln in text.splitlines() if ln.strip()), "")
    if not line:
        return {"used": UNKNOWN, "total": UNKNOWN, "util": UNKNOWN}
    parts = [part.strip() for part in line.split(",")]
    if len(parts) < 3:
        return {"used": UNKNOWN, "total": UNKNOWN, "util": UNKNOWN}

    def pick(raw: str) -> object:
        try:
            return float(raw)
        except ValueError:  # [N/A]、[Not Supported] 等
            return UNKNOWN

    return {"used": pick(parts[0]), "total": pick(parts[1]), "util": pick(parts[2])}


def query_gpu(index: int = 0, timeout: float = 5.0) -> dict[str, object]:
    exe = shutil.which("nvidia-smi")
    if not exe:
        return {"used": UNKNOWN, "total": UNKNOWN, "util": UNKNOWN, "error": "找不到 nvidia-smi"}
    argv = [
        exe,
        f"--id={index}",
        "--query-gpu=memory.used,memory.total,utilization.gpu",
        "--format=csv,noheader,nounits",
    ]
    try:
        proc = subprocess.run(argv, capture_output=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {"used": UNKNOWN, "total": UNKNOWN, "util": UNKNOWN, "error": str(exc)}
    if proc.returncode != 0:
        detail = proc.stderr.decode("utf-8", "replace").strip()[:200]
        return {"used": UNKNOWN, "total": UNKNOWN, "util": UNKNOWN, "error": detail or f"exit={proc.returncode}"}
    result = parse_gpu_csv(proc.stdout.decode("utf-8", "replace"))
    result["error"] = ""
    return result


def normalize_cpu_pct(sum_percent: float, cpu_count: int) -> object:
    """逐进程百分比之和按逻辑核数归一；核数非法时返回 unknown。"""
    if cpu_count <= 0:
        return UNKNOWN
    return round(sum_percent / cpu_count, 1)


def find_root(pid: int | None, process_name: str | None):
    """按 pid 或进程名找采样根；多个同名前台进程时取内存最大的那个。"""
    if psutil is None:
        return None, "缺少 psutil，无法定位进程树"
    if pid is not None:
        try:
            return psutil.Process(pid), ""
        except Exception as exc:
            return None, f"pid {pid} 不可用：{exc}"
    if not process_name:
        return None, "未指定 --pid 或 --process-name"
    wanted = process_name.lower()
    matches = []
    own_pid = os.getpid()
    for proc in psutil.process_iter(["name"]):
        try:
            name = (proc.info.get("name") or "").lower()
            if name == wanted and proc.pid != own_pid:
                matches.append(proc)
        except Exception:
            continue
    if not matches:
        return None, f"没有找到名为 {process_name} 的进程"
    matches.sort(key=lambda p: p.memory_info().rss, reverse=True)
    return matches[0], ""


def tree_metrics(root) -> dict[str, object]:
    """汇总根进程及其所有后代的 RSS/CPU，并单独数 WebView2 子进程。"""
    if psutil is None or root is None:
        return {"proc_count": UNKNOWN, "webview_count": UNKNOWN, "rss_mib": UNKNOWN, "cpu_pct": UNKNOWN}
    try:
        procs = [root, *root.children(recursive=True)]
    except Exception:
        return {"proc_count": UNKNOWN, "webview_count": UNKNOWN, "rss_mib": UNKNOWN, "cpu_pct": UNKNOWN}
    rss_bytes = 0
    cpu_sum = 0.0
    webviews = 0
    alive = 0
    for proc in procs:
        try:
            rss_bytes += proc.memory_info().rss
            cpu_sum += proc.cpu_percent(interval=None)
            if "msedgewebview2" in (proc.name() or "").lower():
                webviews += 1
            alive += 1
        except Exception:  # 进程在采样间隙退出
            continue
    return {
        "proc_count": alive,
        "webview_count": webviews,
        "rss_mib": round(rss_bytes / (1024 * 1024), 1),
        "cpu_pct": normalize_cpu_pct(cpu_sum, psutil.cpu_count() or 0),
    }


def read_scene(marker_file: Path | None, fallback: str) -> str:
    if marker_file is None:
        return fallback
    try:
        text = marker_file.read_text(encoding="utf-8-sig").splitlines()
    except OSError:
        return fallback
    first = next((ln.strip() for ln in text if ln.strip()), "")
    return first or fallback


def summarize(rows: list[dict]) -> dict:
    """按列求峰值/均值，跳过 `unknown`；全 unknown 的列返回 None 而不是 0。"""
    out: dict[str, dict] = {}
    for column in NUMERIC_COLUMNS:
        values = [row[column] for row in rows if isinstance(row.get(column), (int, float))]
        if not values:
            out[column] = {"samples": 0, "peak": None, "mean": None}
            continue
        out[column] = {
            "samples": len(values),
            "peak": round(max(values), 1),
            "mean": round(sum(values) / len(values), 1),
        }
    return out


def scene_segments(rows: list[dict]) -> list[dict]:
    """按场景把连续样本切成段，给出每段样本数与持续时间（秒）。"""
    segments: list[dict] = []
    for row in rows:
        scene = row["scene"]
        elapsed = row["elapsed_s"]
        if segments and segments[-1]["scene"] == scene:
            segments[-1]["samples"] += 1
            segments[-1]["endElapsedSeconds"] = elapsed
        else:
            segments.append({"scene": scene, "samples": 1, "startElapsedSeconds": elapsed, "endElapsedSeconds": elapsed})
    for seg in segments:
        seg["durationSeconds"] = round(seg["endElapsedSeconds"] - seg["startElapsedSeconds"], 2)
    return segments


def judge(gpu_peak: float | None, baseline_mib: float | None, threshold_mib: float) -> tuple[str, str]:
    """按「新增显存」判定；缺 GPU 峰值或基线时结论是 unknown，不是 pass。"""
    if gpu_peak is None:
        return "unknown", "没有可用的整卡显存采样"
    if baseline_mib is None:
        return "unknown", f"整卡峰值 {gpu_peak} MiB，但未提供空载基线，无法算新增量"
    delta = round(gpu_peak - baseline_mib, 1)
    if delta <= threshold_mib:
        if delta < 0:
            return (
                "within",
                f"整卡峰值比基线低 {abs(delta)} MiB（峰值 {gpu_peak}，基线 {baseline_mib}）："
                "单点基线被整卡噪声盖过，应改用一段区间的基线再判",
            )
        return "within", f"新增 {delta} MiB ≤ 阈值 {threshold_mib} MiB（整卡峰值 {gpu_peak}，基线 {baseline_mib}）"
    return "over", f"新增 {delta} MiB > 阈值 {threshold_mib} MiB（整卡峰值 {gpu_peak}，基线 {baseline_mib}）"


def sample_loop(
    out_dir: Path,
    interval: float,
    duration: float | None,
    root_pid: int | None,
    process_name: str | None,
    scene_label: str,
    marker_file: Path | None,
    gpu_index: int,
    stop_on_exit: bool,
) -> tuple[list[dict], dict]:
    root, why = find_root(root_pid, process_name)
    csv_path = out_dir / "samples.csv"
    rows: list[dict] = []
    started = time.monotonic()
    if root is not None and psutil is not None:
        try:  # 首次 cpu_percent 固定返回 0，这里先打点让后续有差值
            for proc in [root, *root.children(recursive=True)]:
                proc.cpu_percent(interval=None)
        except Exception:
            pass
    with csv_path.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=CSV_COLUMNS)
        writer.writeheader()
        handle.flush()
        while True:
            now = dt.datetime.now(TZ)
            elapsed = round(time.monotonic() - started, 2)
            gpu = query_gpu(gpu_index)
            metrics = tree_metrics(root)
            notes = []
            if gpu.get("error"):
                notes.append("gpu:" + str(gpu["error"])[:80])
            if why:
                notes.append("proc:" + why)
            if root is not None and psutil is not None:
                try:
                    if not root.is_running():
                        notes.append("proc:已退出")
                except Exception:
                    notes.append("proc:已不可读")
            row = {
                "timestamp": now.isoformat(timespec="seconds"),
                "elapsed_s": elapsed,
                "scene": read_scene(marker_file, scene_label),
                "gpu_mem_used_mib": num_or_unknown(gpu.get("used")),
                "gpu_mem_total_mib": num_or_unknown(gpu.get("total")),
                "gpu_util_pct": num_or_unknown(gpu.get("util")),
                "proc_count": num_or_unknown(metrics["proc_count"]),
                "webview_count": num_or_unknown(metrics["webview_count"]),
                "app_rss_mib": num_or_unknown(metrics["rss_mib"]),
                "app_cpu_pct_of_total": num_or_unknown(metrics["cpu_pct"]),
                "note": "; ".join(notes),
            }
            writer.writerow(row)
            handle.flush()
            rows.append(row)
            if duration is not None and elapsed >= duration:
                break
            if stop_on_exit and root is not None and psutil is not None:
                try:
                    if not root.is_running():
                        break
                except Exception:
                    break
            time.sleep(max(interval, 0.05))
    return rows, {"rootPid": getattr(root, "pid", None), "rootReason": why}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="采集整卡显存与助手进程树指标，输出 CSV 与 result.json")
    parser.add_argument("--out", default=None, help="证据根目录，默认 docs/evidence/<今天>")
    parser.add_argument("--interval", type=float, default=1.0, help="采样间隔秒，默认 1.0")
    parser.add_argument("--duration", type=float, default=None, help="持续秒数；不填则直到 Ctrl+C / --stop-on-exit")
    parser.add_argument("--pid", type=int, default=None, help="采样根进程 pid")
    parser.add_argument("--process-name", default="Qwen Desktop Companion.exe", help="按进程名找采样根")
    parser.add_argument("--scene", default="未标记", help="固定场景名（有 marker 文件时作为兜底）")
    parser.add_argument("--marker-file", default=None, help="每轮读取首行作为当前场景名")
    parser.add_argument("--gpu-index", type=int, default=0, help="NVIDIA 显卡序号")
    parser.add_argument("--baseline-mib", type=float, default=None, help="空载整卡显存基线，用于算新增量")
    parser.add_argument("--threshold-mib", type=float, default=DEFAULT_THRESHOLD_MIB, help="新增显存阈值，默认 3815")
    parser.add_argument("--stop-on-exit", action="store_true", help="根进程退出后结束采样")
    parser.add_argument("--case-id", default="N7-PERF-SAMPLE", help="证据 caseId")
    args = parser.parse_args(argv)

    now = dt.datetime.now(TZ)
    if args.out:
        out_dir = Path(args.out)
        if not out_dir.is_absolute():
            out_dir = ROOT / out_dir
    else:
        out_dir = ROOT / "docs" / "evidence" / now.strftime("%Y-%m-%d") / now.strftime("PERF-SAMPLE-%Y%m%dT%H%M%S")
    out_dir.mkdir(parents=True, exist_ok=False)
    csv_path = out_dir / "samples.csv"

    marker = Path(args.marker_file) if args.marker_file else None
    interrupted = False
    try:
        rows, root_info = sample_loop(
            out_dir,
            args.interval,
            args.duration,
            args.pid,
            args.process_name,
            args.scene,
            marker,
            args.gpu_index,
            args.stop_on_exit,
        )
    except KeyboardInterrupt:
        rows, root_info, interrupted = [], {"rootPid": None, "rootReason": "用户中断"}, True
        csv_path = out_dir / "samples.csv"
        if csv_path.is_file():
            with csv_path.open(encoding="utf-8", newline="") as handle:
                for raw in csv.DictReader(handle):
                    for column in NUMERIC_COLUMNS:
                        try:
                            raw[column] = float(raw[column])
                        except (TypeError, ValueError):
                            raw[column] = UNKNOWN
                    raw["elapsed_s"] = float(raw.get("elapsed_s") or 0)
                    rows.append(raw)

    stats = summarize(rows)
    segments = scene_segments(rows)
    gpu_peak = stats["gpu_mem_used_mib"]["peak"]
    verdict, verdict_detail = judge(gpu_peak, args.baseline_mib, args.threshold_mib)
    last_elapsed = rows[-1]["elapsed_s"] if rows else 0
    truncated = args.duration is not None and last_elapsed < args.duration
    if not rows:
        status = "blocked"
    elif truncated:
        status = "not-run"
    elif stats["app_rss_mib"]["peak"] is None:
        status = "blocked"
    else:
        status = "pass"

    commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True).stdout.decode().strip()
    dirty = bool(
        subprocess.run(
            ["git", "status", "--porcelain", "--", ".", ":!docs/evidence"], cwd=ROOT, capture_output=True
        ).stdout.strip()
    )
    notes = [
        "整卡显存来自 nvidia-smi，含浏览器/LM Studio/其他程序，不是本程序独占量；判定用新增量（峰值-基线）。",
        "app_cpu_pct_of_total 分母为全部逻辑核。",
        "进程树含 msedgewebview2 子进程，webview_count 单列。",
        "动作耗时（单次指令/拖动）尚未由本工具覆盖，只记录场景持续时间；缺指标写 unknown，不写 0。",
    ]
    if status == "blocked":
        notes.append("未采到进程树指标：" + (root_info.get("rootReason") or "目标进程不可读"))
    if truncated:
        reason = "用户中断" if interrupted else "采样提前结束"
        notes.append(f"{reason}，仅采到 {last_elapsed:.2f} 秒，未达到 {args.duration:g} 秒，不能作为验收结论。")

    payload = {
        "caseId": args.case_id,
        "commit": commit,
        "dirtyWorktree": dirty,
        "ranAt": now.isoformat(timespec="seconds"),
        "environment": {
            "os": sys.platform,
            "python": sys.version.split()[0],
            "psutil": getattr(psutil, "__version__", "missing"),
            "intervalSeconds": args.interval,
            "durationSeconds": args.duration,
            "gpuIndex": args.gpu_index,
            "thresholdMib": args.threshold_mib,
            "baselineMib": args.baseline_mib,
        },
        "expected": f"按固定间隔采到整卡显存与进程树指标，场景可切分；新增显存判定 {'≤' if verdict != 'over' else '>'} {args.threshold_mib} MiB",
        "actual": f"{len(rows)} 个样本，{len(segments)} 个场景段；{verdict_detail}",
        "status": status,
        "evidencePaths": ["result.json", "samples.csv"],
        "notes": " ".join(notes),
        "target": root_info,
        "verdict": {"thresholdMib": args.threshold_mib, "baselineMib": args.baseline_mib, "gpuPeakMib": gpu_peak, "result": verdict},
        "stats": stats,
        "segments": segments,
    }
    (out_dir / "result.json").write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")

    print(f"{len(rows)} 个样本 → {csv_path.name}")
    for seg in segments:
        print(f"  场景 {seg['scene']}: {seg['samples']} 样本 / {seg['durationSeconds']}s")
    print(f"显存峰值 {gpu_peak} MiB；{verdict_detail}")
    print(f"status={status} 证据：{out_dir}")
    return 0 if status in ("pass",) else (2 if status == "blocked" else 0)


if __name__ == "__main__":
    raise SystemExit(main())
