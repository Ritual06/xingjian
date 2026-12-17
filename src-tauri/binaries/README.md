# Sidecar 二进制目录

Tauri 2 的 `externalBin` 要求文件名带目标平台三元组，例如：

```text
speech-sidecar-x86_64-pc-windows-msvc.exe
music-sidecar-x86_64-pc-windows-msvc.exe
```

阶段 4 / 6 用 PyInstaller 从 `backend/` 打包后放到这里，并在 `tauri.conf.json`
的 `bundle.externalBin` 中登记。M1 尚未包含任何 sidecar。

注意：

- sidecar 的 stdout 只能输出 JSON 行，日志走 stderr。
- 不要提交构建产物，本目录只保留说明文件。
