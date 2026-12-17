# 图片资源

界面运行时用到的图片放在 `public/assets/`（Vite 原样拷贝，可直接用 `/assets/...` 引用）：

| 文件 | 来源 | 用途 |
| --- | --- | --- |
| `qwen-character.png` | 由 `原始参考图/Qwen_角色立绘.jpg` 抠图 | 桌宠静态占位（Live2D 完成前） |
| `qwen-portrait.png` | 同一立绘的头部裁切 | 主面板问候卡 |
| `deep-sea.jpg` | `原始参考图/深海鲸鱼壁纸.png` 压缩 | 浏览器预览的桌面背景 |

重新生成：`python scripts/prepare_assets.py`（需要 Pillow、numpy、scipy）。

本目录保留给设计源文件（PSD、分层导出等），不要把 4K 原图直接打进安装包。
