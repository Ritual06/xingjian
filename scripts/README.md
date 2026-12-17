# 脚本入口及副作用

从仓库根执行。下面“只读”指不控制用户业务应用；验证会生成 dist/target 和 evidence。

| 脚本 | 用途 | 操作范围 |
| --- | --- | --- |
| `python scripts/verify.py` | 当前推荐自动基线 | 类型/构建/双端测试；Rust A04 含 Q08 deadline/worker/管道/部分候选与 latest-started 故障回归；A10 为维护脚本纯函数单测；A11 为依赖归类检查；可选长路径夹具；每次写独立 A00 证据目录 |
| `python scripts/check_dependency_hygiene.py` | 依赖归类检查（基线 A11） | 只读扫描 `src/**`、`scripts/**`、`tests/**`、`vite.config.*` 的 import，判「运行时用了却没声明 / 只在 dev 里 / 验证工具混进 dependencies」；`--json` 出机器可读结果；退出码 1 表示有 error；`DEV_ONLY_SRC` 名单内的开发版专属文件按工具归类，引用方须有 `import.meta.env.DEV`（D36） |
| `python scripts/make_longpath_fixture.py` | 构造/清理 A05 长路径夹具 | 只碰 `%TEMP%\qdc-longpath-fixture`；创建带 `\\?\` 前缀的 31 层目录与叶子文件，`--cleanup` 删除；不读写用户资料区 |
| `python scripts/perf_sampler.py` | N5/N7 性能采样 | 只读采样，不启动应用：按间隔查整卡显存（`nvidia-smi`）与目标进程树 RSS/CPU，场景名从 `--marker-file` 首轮读取；写 `samples.csv` + `result.json`；显存是整卡值，判定用新增量（需 `--baseline-mib`），缺指标记 `unknown` |
| `bash scripts/verify.sh` | 历史基线入口 | 需 Git Bash、Node、Cargo；字段格式沿用旧约定 |
| `python scripts/check_project_docs.py` | 文档链接与证据元数据检查 | 只读检查；默认写历史 DOCS-CHECK 路径，保留既有证据时请改用 `--output` |
| `python scripts/check_project_docs.py --output <新路径>/result.json` | 非覆盖文档检查 | 指定新证据文件；目标存在时拒绝覆盖 |
| `node scripts/verify_csp_candidate.mjs http://127.0.0.1:9228 release` | Q10 WebView2 CSP 检查 | 连接已启动的本机调试端口；会重载主页面并做临时 style/远端阻断探测，检查实际 response header、资源和五窗只读 IPC；不会启动或退出应用 |
| `diag_everything.py` | Everything PID/IPC 采样 | 先看 `--help`；不保证客户端脱离自动化作业存活 |
| `verify_search_matrix.py` | 真实索引矩阵 | 会在 Documents/QDC搜索测试 内创建/移动夹具；不是应用 UI 端到端测试 |
| `poc_asr_file.py` | N4.2 离线识别 POC | 需 `.venv-speech` 与 `.models/`；只读 WAV、不联网、不碰麦克风 |
| `verify_asr_file.py` | N4-ASR 证据生成 | 同上；前置缺失时写 `blocked` 而不是伪造通过 |
| `verify_speech_sidecar.py` | N4.1/N4.2 真实进程端到端 | 用 `.venv-speech` 拉起 speech sidecar，跑 10 项协议边界 + Rust 宿主 spawn 联调（`--no-host` 跳过）；只读自带 WAV、**不碰麦克风**；写新证据目录 |
| `verify_bundle.py` | N5 打包产物记录 | 只读检查安装包并算 SHA-256；**不会**执行安装/卸载 |
| `verify_search_argv.py` | Q01 参数隔离只读矩阵 | 在桌面 `qdc-argv-fixture` 建 4 个空文件并做只读查询；**不会**执行 `-exit`/`-reindex`，开关语义用不存在的 `-zzprobe` 探测；写新证据目录 |
| `win_layout_probe.py` | Win32 窗口几何探针 | 部分命令会移动应用窗口；历史 DPI 证据工具 |
| `python -I scripts/capture_windows.py <目录> <前缀>` | 真机逐窗截图（2026-11-11） | 只读：按 `win_layout_probe list` 的物理矩形截取本程序各窗口（需 Pillow），**只截应用窗口不截整屏**；窗口半透明时背后内容会一起入图，含个人文件名时不要入库 |
| `python -I scripts/hit_probe.py` | 鼠标下窗口与前台窗口 | 只读：报当前光标下的顶层窗口（含 `WS_EX_TRANSPARENT`）与前台窗口，用于桌宠透明区穿透判定 |
| `python -I scripts/backdrop_probe.py <x> <y> <w> <h> [秒]` | 透字检测背景（Q16-F1） | 在指定物理矩形放一块白字黑底窗口并压到 Z 序最底层，到时自动关闭；需要带 tkinter 的 Python（本机 `veighna_studio` 的 Python 没有）；运行期间它占着前台，电脑操作的点击会被拦 |
| `python -I scripts/vis_watch.py <pid> [秒]` | 窗口可见性时间线 | 只读：每 200 ms 采样指定进程各顶层窗口的可见性与前台窗口，只在变化时打印 |
| `qqmusic_poc.py` | 历史精准音乐 POC | play/all 会双击歌曲、改变真实播放；不要作为常规回归自动运行 |
| `prepare_assets.py` | 静态素材导出 | 覆盖 public/assets 导出；当前缺父目录原始 JPG，不能复现 |
| `make_icons.py` | 应用图标导出 | 覆盖 src-tauri/icons；依赖 Pillow/numpy |
| `archive/everything_legacy.py` | 历史旧实现 | 已过时：UTF-8、查询分词和超时行为不适合作验收 |

本轮没有运行带音乐/窗口操作副作用的脚本。Python 开放下界 requirements 仍待 N0/N4 锁定，工具目录不要直接加入产品运行依赖。

### 复测发布版语音组件

从项目根目录运行以下命令。测试会启动指定语音组件并注入模拟采集，不打开真实麦克风。

```powershell
python -X utf8 scripts/verify_capture_protocol.py --sidecar-exe src-tauri/target/release/speech-sidecar/speech-sidecar.exe
```

记录含实际命令和各用例判定。可另加 `--no-record` 将结果交给上层脚本汇总。 [stage-input 的 9 项回归](../docs/evidence/2026-11-15/N4-CAPTURE-PROTOCOL-20261115T105526/result.json)
