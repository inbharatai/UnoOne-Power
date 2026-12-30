<p align="center">
  <img src="brand/header.svg" width="100%" alt="UnoOne Power by InBharat AI — Local and cloud AI for Windows">
</p>

<p align="center">
  <a href="https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.3"><strong>Download for Windows x64</strong></a> &nbsp; · &nbsp;
  <a href="docs/START.md">First local chat</a> &nbsp; · &nbsp;
  <a href="https://github.com/inbharatai/UnoOne-Power/wiki">Wiki</a> &nbsp; · &nbsp;
  <a href="docs/BUILD.md">Build from source</a> &nbsp; · &nbsp;
  <a href="https://github.com/inbharatai/UnoOne-Power/issues/new/choose">Report a bug</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="brand/license.svg" height="28" alt="UnoOne Power Community License 1.0"></a>
  <a href="https://github.com/inbharatai/UnoOne-Power/actions/workflows/desktop-ci.yml"><img src="https://github.com/inbharatai/UnoOne-Power/actions/workflows/desktop-ci.yml/badge.svg?branch=main" alt="Power checks"></a>
</p>

# One workspace. Choose where AI runs.

**UnoOne Power** is a Windows desktop assistant from [InBharat AI](https://www.inbharat.ai). Run a language model on your PC, bring your own cloud provider, or start locally and review a request for cloud help. Keep your working material in a local vault and choose which files the assistant can use.

> [!IMPORTANT]
> **Public beta · Windows x64 · unsigned.** The ZIP includes the desktop application and a setup guide. SmartDeploy checks this PC, recommends a Gemma model and installs your selection. Models download separately after you choose. Bring your own key for cloud use. See [beta coverage and test results](docs/STATUS.md).

![UnoOne Power chat with prompt suggestions, attachment controls and the local runtime indicator](docs/assets/chat.png)

*The chat workspace in an earlier Power build, shown after local setup. A new installation starts with vault setup.*

## Get a first answer

1. **[Download the Windows ZIP and checksum](https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.3).** [Verify](docs/START.md) the ZIP, extract it and open `UnoOne-Power.exe`. Create a local vault.
2. **Choose Set up a local model** or open **Model → Local models**. SmartDeploy checks memory and disk space. Choose **Gemma 4 E4B** for a lighter setup, **Gemma 4 12B** for a larger model, or both. The combined download is about 13.81 GB plus the runtime.
3. **Select Install and load.** Power verifies the CPU runtime, model and matching vision file. It starts one model at a time. Prefer a file you already own? [Copy a local GGUF into Power or link it in place](docs/START.md).
4. **Ask a question.** With Local selected, try *“What is 17 plus 25? Give only the two digits.”* Then try summarizing a paragraph from a disposable note.
5. **Find that answer later.** Go to **Memory → Conversations** and search for `17 plus 25` or `42`. Choose **Open chat** to return to the original conversation. [How saved history works](docs/START.md#find-a-saved-conversation).

**Want it ready when you return?** Choose *Unlock with Windows* for this vault only on a trusted Windows account. Select *Load and use at startup* for the local model. You can change either preference independently.

[Full installation and recovery guide](docs/START.md) · [What works in this beta](docs/STATUS.md) · [Android companion](https://github.com/inbharatai/UnoOne-Mobile)

## Choose your route

| Mode | Where the answer comes from | A good first use |
| --- | --- | --- |
| **Local** | Your loaded model on this PC | Work offline after setup. Try drafting from a local note. |
| **Hybrid** | Start locally and review any proposed provider handoff | Ask a harder question and inspect what would leave the device. |
| **Cloud** | Your configured provider using your credentials | Try a provider model with a short, non-sensitive prompt. |

Open **Model → Providers & routing** to connect Sarvam, OpenRouter or Ollama Cloud using your own key and review the selected route. A provider can receive the content you authorize and may charge for requests. Local inference, downloading software and using a network tool are separate operations. Review the destination and scope before approving an action.

## Inside Power

[Follow a request through the Harness](docs/CAPABILITIES.md) and try a small two-order task. The guide connects each step to the code, from model routing to tool approvals and task records.

| Component | What it does | Explore |
| --- | --- | --- |
| SmartCore | Estimates what the hardware can run | [Runtime selection](packages/runtime-select) |
| SmartDeploy | Recommends, verifies and loads your choice of local models | [Model Manager](apps/desktop/src/src/components/ModelManager.tsx) |
| SmartBridge | Connects routing choices to the native host | [Desktop source](apps/desktop/src-tauri/src) |
| Vault | Stores encrypted local records | [Vault core](packages/vault-core) |
| Universal Harness | Applies the tool and permission boundary | [Harness adapter](packages/pai-harness-adapter) |
| Local training | Handles training consent, jobs and evaluation | [Training code](apps/desktop/src-tauri/src/training_job.rs) |

Optional speech, vision, managed search and training assets are separate. WhatsApp pairing and certain web connection actions are disabled in this Windows preview.

## Build something with us

Start with the [Windows build guide](docs/BUILD.md). The UI uses React and TypeScript. Rust and Tauri host the model lifecycle, vault, approval flow and native tools.

* **Testing on a different PC?** Share the Windows version, RAM range, model and first-load time in [Discussions](https://github.com/inbharatai/UnoOne-Power/discussions). Keep logs, prompts and private paths out of the post.
* **Found a regression?** [Open a reproducible issue](https://github.com/inbharatai/UnoOne-Power/issues/new/choose) or add a small fixture under [frontend tests](apps/desktop/src/tests).
* **Improving a feature?** Read [CONTRIBUTING.md](CONTRIBUTING.md), reproduce the behavior and submit a focused patch. Handle sensitive findings through [private reporting](SECURITY.md).

## License and brand

[**UnoOne Power Community License 1.0**](LICENSE) covers the original community-licensed work. You can use it, study it, report bugs and contribute through attributed source forks under its terms. Redistributing covered binaries, offering a hosted service or rebranding covered material requires permission. See [NOTICE.md](NOTICE.md) for scope, existing [Apache 2.0](LICENSE-APACHE) rights and other component licenses.

The [purple eye O](brand/unoone-power.svg) identifies UnoOne. Built in Bharat by [InBharat AI](https://www.inbharat.ai).
