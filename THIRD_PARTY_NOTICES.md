# 第三方组件记录

本仓库公开项目源码和依赖清单，不分发预编译运行库、语音模型、安装器或便携包。项目自身授权沿用既有状态，本文件不授予项目代码的新许可。

| 组件 | 用途 | 许可/来源 |
|---|---|---|
| Tauri / Wry / Tao | 桌面与 WebView | MIT / Apache-2.0，具体版本见 Cargo.lock |
| libmpv、其链接的 FFmpeg 与其他组件 | 原生解码 | 本次预编译构建涉及 GPL，保留 runtime/licenses/mpv-LICENSE.GPL；不可假定为纯 LGPL 构建 |
| Rust crates | 网络、序列化、系统适配等 | Cargo.lock 固定版本；许可见各依赖的项目声明 |
| 原 V1.2.1 图标 | Windows 应用图标 | 沿用用户提供素材，未重新声明授权 |
| Microsoft Edge WebView2 | 系统 WebView 运行环境 | Microsoft 条款；便携 ZIP 不捆绑完整运行环境 |
| whisper.cpp b5907 CPU x64 | 离线识别 | MIT，保留 whisper/LICENSE 和 whisper/dependency.json |

whisper.cpp 使用官方 ggml-org/whisper.cpp b5907 发布资产 whisper-bin-x64.zip，SHA-256 为 ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b。模型从 ggerganov/whisper.cpp 按需下载，固定大小与 SHA-256，不随包分发。测试语音为本地合成，柴犬 SVG 为本项目绘制，无配乐。

libmpv 预编译来源：
https://github.com/shinchiro/mpv-winbuild-cmake/releases/tag/20261210

使用资产 `mpv-dev-x86_64-20261210-git-afd386480c.7z`，mpv 上游提交以该构建记录为准：
https://github.com/mpv-player/mpv/tree/afd386480c

构建脚本与依赖配方：
https://github.com/shinchiro/mpv-winbuild-cmake

二进制再分发前须完成：核实该二进制全部依赖、准确配方版本、许可证与完整对应源码的提供方式；只提供上游链接不能代替履行对应源码义务。当前生成安装/便携测试包用于本地验证，不视作已经完成此项。


## 本地 SenseVoice 支持（Windows x64）

- sherpa-onnx-core 2.0.4（Apache-2.0），取自 PyPI Windows x64 wheel 的 `sherpa-onnx-c-api.dll`；对应源码 https://github.com/k2-fsa/sherpa-onnx/tree/v2.0.4 ，许可见 `licenses/sherpa-onnx-LICENSE`。
- 同一 wheel 的 `onnxruntime.dll`（ONNX Runtime 1.28.2，MIT），许可和第三方清单见 `licenses/onnxruntime-LICENSE`、`licenses/onnxruntime-ThirdPartyNotices.txt`。二进制校验值与 C 接口版本绑定，见 `crates/ai-engine/src/sensevoice.rs`。
- 用户可自行下载的 SenseVoiceSmall 量化模型及词表不随程序分发。下载源 https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17 ，使用前请查阅该模型 LICENSE 指向的 FunASR 模型许可，不将运行库的开源许可等同于模型授权。
