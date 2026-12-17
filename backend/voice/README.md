# 知更鸟语音服务（GPT-SoVITS，GPU）

`gsv_server.py` 是云笺的常驻语音服务，运行目录为 `D:\Yunjian-voice`（可用环境变量 `YUNJIAN_GSV_ROOT` 改）。
云笺启动时由 `src-tauri/src/services/gsv.rs` 拉起（低优先级、加入 Job，随云笺退出），只监听 127.0.0.1:9881。

目录约定（均不入库）：

- `venv\`：Python 3.11 + PyTorch 2.7.1 CUDA 12.8 + 推理依赖
- `src\GPT-SoVITS-main\`：GPT-SoVITS 源码；`GPT_SoVITS\pretrained_models\` 下以目录链接挂接 HuBERT、RoBERTa、sv
- `nltk_data\`：英文发音用的 nltk 数据（来自 ModelScope `XXXXRT/GPT-SoVITS-Pretrained`），服务通过 NLTK_DATA 读取，运行时不联网
- `voices\知更鸟\`：角色权重与参考音频（aihobbyist 合集，CC-BY-NC，**仅个人使用，不得二次分发，不得打包进安装包**）

实测（RTX 5070，2026-11-12）：整卡显存增量约 0.9 GB（峰值约 1.05 GB），预热后开口延迟 1.0–1.4 s，打断 < 200 ms。
没有语音包或显存不足时，云笺自动回退到本地 Matcha / SAPI 播报。
