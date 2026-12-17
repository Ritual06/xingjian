# Live2D 桌宠预览与角色资源

## 本地预览

开发版桌宠右键菜单可在 PNG 立绘和 Cubism 模型之间切换。预览使用
PixiJS 6.5.10 与 pixi-live2d-display 0.4.0 的 Cubism 4 入口，Core 与模型由本机提供。
确认相应条款后，从官方 Web SDK 取得 Cubism 4 Core，准备有权使用的 Cubism 4 模型。
[官方 Web SDK](https://www.live2d.com/en/sdk/download/web/) · [Haru 样例](https://www.live2d.com/en/learn/sample/haru/) · [样例条款](https://www.live2d.com/en/learn/sample/model-terms/)

```text
assets/live2d/local/
├── live2dcubismcore.min.js
└── model/
    ├── model.model3.json
    └── 模型清单引用的 moc3、纹理、动作、表情等文件
```

将导出清单复制为 `model.model3.json`，保留清单内引用的相对路径。验证时记录 SDK 版本、
资源来源和 SHA-256。`assets/live2d/local/` 由 Vite 开发服务器读取，Git 和发行构建均排除此目录。

```powershell
$env:VITE_PET_LIVE2D = '1'
npm run dev
```

打开 `http://127.0.0.1:1420/?window=pet`，右键选择「预览 Live2D」。测试原生窗口时，停止上述
Vite，再从设置了同一个环境变量的终端运行 `npm run tauri:dev`。已有安装版运行时，可先将
`QDC_CONFIG_DIR` 指向已创建的独立测试目录（绝对路径），用于隔离配置和单实例标识。

- 待机使用模型的 `Idle` 动作组。其他状态按 `listening`、`thinking`、`executing`、
  `success`、`error` 播放同名动作组的第一条动作。各状态可提供同名表情，包括 `idle`。
- 播报开关驱动 `ParamMouthOpenY` 的周期性开合。取景沿用原桌宠的全身、半身与缩放设置。
  原生预览按画布矩形接收拖动和菜单事件，矩形内部的透明区域也会接收点击。
- 隐藏窗口和减少动态效果会暂停连续渲染。切回立绘会释放模型和 Pixi 渲染器。
  Core、模型或 WebGL 初始化失败时恢复 PNG，右键「重试 Live2D」可查看失败原因并再次加载。

完成真实 Core 和模型的浏览器、WebView2 验证后，再评估发布。云笺原角色仍需分层补绘和绑定。

阶段 7 完成后，此目录应包含 Cubism 导出的运行时文件：

```text
assets/live2d/qwen/
├── qwen.model3.json
├── qwen.moc3
├── qwen.physics3.json
├── qwen.cdi3.json
├── textures/
│   ├── texture_00.png
│   └── ...
├── motions/
│   ├── idle.motion3.json
│   ├── listening.motion3.json
│   ├── thinking.motion3.json
│   ├── executing.motion3.json
│   ├── success.motion3.json
│   └── error.motion3.json
└── expressions/
    ├── smile.exp3.json
    └── confused.exp3.json
```

## 当前状态

- 桌宠窗口默认使用 `public/assets/character.png`（由原始立绘抠图得到的 PNG）。
- 没有分层 PSD，也没有绑定参数，**不是 Live2D 模型**。
- 必须按方案 12.2 重新分层补绘，再在 Cubism Editor 里绑定
  `ParamAngleX/Y/Z`、`ParamEyeLOpen`、`ParamMouthOpenY` 等参数。

## 接入方式（后续）

### 原角色分层与补绘

参考工作区上一级的 `原始参考图/Qwen_角色立绘.jpg`。以下左右均按画面方向描述。以原图为对齐参考，分层后保留透明背景，单独检查遮挡下的补绘。

| 部位 | 分层和补绘要求 | 绑定前检查 |
| --- | --- | --- |
| 脸、双眼、嘴 | 脸底补齐刘海和侧发盖住的额头、太阳穴。双眼各拆眼白、虹膜、上睫毛、下睫毛和高光，补齐被睫毛遮住的虹膜。嘴拆上下唇和口腔，补闭口与张口所需的颜色。 | 单侧眨眼、闭眼、视线移动、闭口到张口均不露白边。 |
| 头发、帽饰、耳饰 | 后发置于肩背后，刘海、左右侧发和画面右侧胸前长辫分别成层。帽身、蝴蝶结垂带及两侧耳饰分别成层。补全帽下头顶和侧发下的肩颈。 | 头转和发丝摆动时，头顶、肩颈和辫子根部连续。 |
| 上身、双臂、折扇 | 上身和领口在前景物移开时仍有完整颜色。画面左侧持扇手、袖口、扇面和扇坠分别成层，并按手指压住扇骨的关系保留前后遮挡。 | 扇子和袖口轻摆时，手指仍抓住扇柄，胸前不会露出扇形缺口。 |
| 披袖、裙摆、手袋 | 左右披袖分别成层，裙面与内衬分开。画面右侧提袋手、链条、袋身和垂穗单列。补足袖口后方的腕部、披袖后方的裙面。 | 下摆和配饰摆动时不露底色，手与链条连接稳定。 |

先验收脸部、上半身及半身取景，再验收全身裙摆与配饰。中立姿势需与原图对照。绑定完成后用极限角度、闭眼、张口及发饰摆动复查遮挡，不以静态合成预览作为绑定通过依据。

### 原角色接入

将导出的云笺模型按上述目录接入，逐项检查六态、口型、全身和半身取景。关闭本地语言模型服务后，
检查桌宠能否独立待机（方案 7.5 验收）。

## 版权

原始立绘仅限个人展示使用；对外分发前需确认角色形象与 Qwen 相关商标的授权。
