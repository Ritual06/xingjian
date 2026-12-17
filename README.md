# 星笺（Xingjian）

「星笺」是 Windows 本地 AI 桌面伙伴。常驻舞台承载 PNG 桌宠、对话框、星图和工具结果。信笺本提供聊天和设置。当前版本已有 Windows x64 安装候选，验收进度见[项目状态](docs/README.md#status)。

## 快速开始

### 浏览器预览

```powershell
npm ci
npm run dev
```

打开本机 `http://127.0.0.1:1420/` 预览舞台，追加 `?window=main` 预览信笺本。浏览器模式使用演示数据。

### Windows 桌面应用

开发构建需要 Node.js、Rust、Visual Studio C++ Build Tools 和 WebView2。运行 `npm run tauri:dev` 同时启动 Vite 和桌面应用。

默认推理使用打包资源中的 llama.cpp Vulkan 运行时。请先在信笺本设置中指定本机 GGUF 模型路径。也可以在设置中切换到 LM Studio，启动它的本地服务并选用已加载模型。

### 语音模型配置

NSIS 安装包自带语音组件。准备已验证的 `sherpa-onnx-paraformer-zh-small-2024-03-09` 模型，将同一模型目录里的 `model.int8.onnx` 和 `tokens.txt` 放到安装目录的 `speech-sidecar/model/`。也可以从 PowerShell 为这次启动指定已有模型目录：

```powershell
$env:QDC_ASR_MODEL_DIR = 'D:\Models\sherpa-onnx-paraformer-zh-small-2024-03-09'
& 'C:\path\to\qwen-desktop-companion.exe'
```

重启应用后，在设置页重新检测语音。引擎和麦克风均就绪时，可在输入框按住说话，松开后检查回填文本，再按 Enter 发送。

```bash
npm ci
npm run tauri:dev     # 开发模式（会自己拉起 Vite，不要单独运行 target/debug 里的 exe）
npm run tauri:build   # 生成 NSIS 安装包
```

> ⚠️ 直接双击/运行 `src-tauri/target/debug/qwen-desktop-companion.exe` 会打开空白窗口并显示
> `ERR_CONNECTION_REFUSED 127.0.0.1`：开发构建的界面从 `http://127.0.0.1:1420` 加载，
> 没有 Vite 服务就没有页面。要用独立可执行文件请走 `npm run tauri:build`。
> 出现该错误不是程序损坏，先关闭窗口，用 `npm run tauri:dev` 重新启动即可。

> 本机已完成编译与运行验证：Rust 1.99.1 + VS Build Tools 2022（MSVC 14.44 + Win11 SDK 26100），
> `cargo check`、`cargo test`、`npm run tauri:dev` 均通过，应用已在真实桌面启动。
> 工具链安装过程与踩到的网络问题记录在 `docs/技术手册.md`。

## 目录结构

```text
qwen-desktop-companion/
├── src/                      # Vue 前端
│   ├── pages/                # 舞台窗口与信笺本
│   ├── components/           # 玻璃卡片、输入条、结果卡、工具状态等
│   ├── stores/               # assistant / music / files / windows
│   ├── services/             # tauri-bridge（唯一后端入口）、事件、mock
│   ├── types/                # 与 Rust models 对应的类型
│   └── styles/               # 设计令牌与基础样式
├── src-tauri/                # Rust 主进程
│   ├── src/commands/         # Tauri 命令（窗口 / 指令 / 文件 / 音乐）
│   ├── src/orchestrator/     # 意图路由、工具白名单、策略、结果
│   ├── src/services/         # LM Studio / Everything / 音乐适配器
│   ├── src/executor.rs       # 唯一工具执行入口
│   ├── capabilities/         # 窗口权限
│   └── tauri.conf.json       # 舞台与信笺本定义
├── backend/                  # Python sidecar 骨架（speech / music / files）
├── assets/live2d/            # Live2D 资源占位说明
├── docs/                     # STATUS + architecture / plans / reviews / logs / evidence
├── tests/                    # 单元 / 集成 / 手工验收
└── scripts/                  # 素材与图标生成
```

## 常用脚本

| 命令 | 说明 |
| --- | --- |
| `python scripts/verify.py` | 自动基线（无需 npm/bash 在 PATH），原始结果保存到 docs/evidence |
| `python scripts/check_project_docs.py` | 检查文档链接和证据引用 |
| `npm run dev` | Vite 开发服务器（端口 1420，严格端口） |
| `npm run build` | 类型检查 + 生产构建 |
| `npm run typecheck` | 仅 `vue-tsc` 类型检查 |
| `npm test` | 前端单元测试（Vitest） |
| `npm run tauri:dev` | 启动桌面应用 |
| `python scripts/prepare_assets.py` | 从原始立绘生成透明 PNG 与压缩壁纸 |
| `python scripts/make_icons.py` | 重新生成应用图标 |

## 设计约束

- 颜色全部取自 `src/styles/tokens.css`（深海蓝 `#101B37`、玻璃蓝 `#233C68`、
  强调 `#6378D9`、浅雾紫 `#A6B5F5`、冰白 `#E9F1FF`）。
- 圆角 14–20 px，动效 100–180 ms，正文 13–15 px。
- 任何非真实数据必须显示「演示」标记。
- 工具完成结果为 `success` / `failed` / `unverified` / `denied`，执行中另有 `pending`。
- 新增工具必须同时改 `src-tauri/src/orchestrator/tool_registry.rs`、`src/types/assistant.ts`
  与 `docs/技术手册.md`。

## 相关文档

- [架构说明](docs/技术手册.md#architecture)
- [接口约定](docs/技术手册.md#interfaces)
- [窗口与快捷键](docs/技术手册.md#windows)
- [当前状态与里程碑](docs/README.md#status)
- [文档总入口](docs/README.md)
- [维护约定](docs/维护说明.md#rules)
- [工具链搭建记录](docs/技术手册.md#toolchain)
- [显存实测](docs/开发日志.md#performance)

## 维护状态

这是作者的个人项目，已做出可用版本，但**不承诺后续维护**：Issue 与 Pull Request 可能不会得到回应，接口和界面也不保证向后兼容。

- 语音：仓库不含语音模型与语音包，需要的人自行准备 sherpa-onnx 模型或 GPT-SoVITS 服务（见 `backend/voice/README.md`）。
- 本地模型：不随仓库分发，请在设置里指定自己的 GGUF 路径，或接入自己的 LM Studio 服务。
- 立绘与美术素材来源见 [ASSETS.md](ASSETS.md)，代码许可见 [LICENSE](LICENSE)（MIT）。
