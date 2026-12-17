# backend / sidecar

Python 侧只承担「主程序不该做的事」：麦克风、音频模型、第三方音乐协议的适配。
所有 sidecar 都必须遵守 `common/protocol.py` 的行式 JSON 协议。

## 目录

```text
backend/
├── common/protocol.py      # 行式 JSON 读写、错误转换、日志
├── speech/main.py          # 语音 sidecar 骨架（阶段 6）
├── music/main.py           # QQ 音乐 sidecar 骨架（阶段 4）
└── README.md              # 运行状态与约定
```

## 现状

| 模块 | 状态 | 行为 |
| --- | --- | --- |
| `speech` | 骨架 | `health` 返回未加载模型；`asr.transcribe` 明确报未实现 |
| `music` | 骨架 | 一律返回 `connected: false`；播放请求报未实现 |
| 旧文件搜索脚本 | 已归档 | 见 scripts/archive/everything_legacy.py，不再作为当前验收工具 |

**故意不返回假成功**：sidecar 未接入时主程序会显示「未连接 / 未验证」，
这比伪造一个播放成功更符合方案第 4 章的验收要求。

## 运行

```bash
# 健康检查
python backend/speech/main.py --health
python backend/music/main.py --health

# 协议联调（手动喂一行请求）
echo '{"id":"1","method":"music.connection","params":{}}' | python backend/music/main.py

# Everything 实测
python scripts/archive/everything_legacy.py "人工智能数学" -n 10
```

## 打包约定

- Tauri `bundle.externalBin` 需要 `speech-sidecar.exe` / `music-sidecar.exe`
  这类带 `-$TARGET_TRIPLE` 后缀的文件；阶段 9 再用 PyInstaller 生成。
- sidecar 不随主程序启动，由 Rust 在需要时拉起，避免常驻占用内存。
- 凭据（QQ 音乐 token）只放 DPAPI 保护的存储，不写日志、不进 Git。

2026-11-04：真实基础音乐当前由 Rust WinRT 实现，不使用 Python music 骨架。speech/music 均未接 Rust 子进程管理；externalBin 只是待实施约定。CLI 实验脚本位于 scripts，见[脚本说明](../scripts/README.md)。
