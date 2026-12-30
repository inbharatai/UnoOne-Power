<p align="center">
  <img src="brand/header.svg" width="100%" alt="UnoOne Power by InBharat AI — private, model-agnostic personal AI for Windows">
</p>

<h1 align="center">Your AI. Your hardware. Your memory.</h1>

<p align="center">
  <strong>A model-agnostic, hardware-adaptive personal AI workspace for Windows.</strong><br>
  Bring your own GGUF model. Run AI locally. Keep your knowledge, skills and memory. Connect cloud intelligence when you choose.
</p>

<p align="center">
  <a href="https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.3"><strong>Download Power for Windows</strong></a> &nbsp;·&nbsp;
  <a href="docs/START.md">Quick start</a> &nbsp;·&nbsp;
  <a href="docs/CAPABILITIES.md">Architecture & tools</a> &nbsp;·&nbsp;
  <a href="docs/BUILD.md">Build from source</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="brand/license.svg" height="28" alt="UnoOne Power Community License 1.0"></a>
  <a href="https://github.com/inbharatai/UnoOne-Power/actions/workflows/desktop-ci.yml"><img src="https://github.com/inbharatai/UnoOne-Power/actions/workflows/desktop-ci.yml/badge.svg?branch=main" alt="Power checks"></a>
</p>

**UnoOne Power** unifies local AI inference, intelligent model and provider routing, encrypted persistent memory, personal knowledge, reusable skills, consent-controlled learning and verified desktop execution in one workspace.

It is designed around a simple distinction: **a model supplies intelligence; UnoOne manages your AI workspace, resources, memory and authority.** Switch to a different compatible model without discarding your saved conversations, knowledge or skills. Your workspace is not defined by one model vendor.

> [!IMPORTANT]
> **Public beta · Windows x64 · unsigned.** The downloadable app does not bundle model weights or credentials. SmartDeploy provisions a verified CPU runtime and either the recommended starter models or your own compatible local GGUF. GPU runtimes, training, managed search, speech and SmartVM require the relevant additional assets. See [tested capabilities and release limits](docs/STATUS.md).

![UnoOne Power chat workspace with local runtime status, prompt suggestions and attachment controls](docs/assets/chat.png)

*UnoOne Power workspace from an earlier build, shown after local setup.*

## Why UnoOne Power?

- **Bring your own AI.** Use compatible GGUF models rather than a fixed model catalogue, or connect your own supported cloud provider.
- **Make existing hardware more useful.** Hardware-aware model admission, adaptive context and cache settings, CPU/GPU execution paths and Mixture-of-Experts (MoE) placement help accommodate larger models within available resources.
- **Keep your AI's working memory.** Conversations, evidence, preferences, verified skills and task records live separately from the serving model in the local encrypted vault.
- **Go beyond chat.** The Universal Harness connects model reasoning to permission-scoped tools and verifiable task execution.
- **Learn under your control.** The Private Learning Engine separates retrieval, corrections, skills, training consent, adapter evaluation and activation.

## Get started

**1. Install Power.** [Download the Windows x64 ZIP and SHA-256 checksum](https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.3), [verify the archive](docs/START.md), extract it and open `UnoOne-Power.exe`. Create your local vault. WebView2 is required; keep Windows security protections enabled.

**2. Choose your own local model or use the guided setup.**

| Bring your own GGUF | Guided first-time setup |
| --- | --- |
| Open **Model → Local models**, expand **Already have a GGUF?**, and install or verify the CPU runtime. Under **Available Models → Add a local model**, select a compatible chat GGUF or a folder. Copy the files into Power's private storage or link them in place. | Open **Set up a local model**. SmartDeploy checks your machine and offers verified downloads of Gemma 4 E4B (5.97 GB) or 12B (7.84 GB), including matching vision files. These are convenient starter choices, **not required models**. |

**3. Load and use the model.** Choose **Load Model** (or **Install and load** for the guided setup). Power checks the artifact and available resources before starting it. Select **Local**, ask a question and try working with a disposable test document.

**4. Return to your work.** In **Memory → Conversations**, search a saved question or reply and reopen its conversation. On a trusted Windows account, you can separately opt in to **Unlock with Windows** and **Load and use at startup**.

[Full setup, import, offline installation and recovery guide](docs/START.md) · [Bring your own GGUF](docs/START.md#already-have-a-gguf-or-working-offline) · [Android companion](https://github.com/inbharatai/UnoOne-Mobile)

## Hardware-aware inference — SmartCore + SmartDeploy

Running a model is not just about its parameter count. UnoOne evaluates the actual artifact, runtime and resource constraints before admitting a model.

| Capability | How Power handles it |
| --- | --- |
| **Universal GGUF admission** | Reads the artifact's own metadata and measured file size. Compatible user-provided models outside the predefined tiers can enter the same admission path. |
| **Hardware and runtime selection** | Measures total and available RAM, storage and available VRAM where supported; checks allocation/commit headroom and installed runtime availability. CPU works without a dedicated GPU; compatible CUDA and Vulkan paths are available with their runtimes. |
| **Loading, unloading and offloading** | Manages the model server lifecycle and supports selected GPU-layer placement (`-ngl`), CPU-resident weights and deliberate model switching. |
| **Mixture-of-Experts (MoE)** | Detects the expert count declared in GGUF metadata and supports CPU expert placement (`--cpu-moe`), keeping expert weights in system RAM while supported GPU configurations can handle selected attention and KV work. |
| **Adaptive context** | Derives the trained model context ceiling, estimates KV-cache allocation and adjusts requested context when the measured resource budget requires it. |
| **KV-cache optimization** | Supports quantized K/V cache formats (`q8_0`, `q4_0`) and compatible flash-attention settings to reduce context memory pressure. |
| **Verified speculative decoding** | Supports prompt-lookup speculation and compatible draft-model decoding, with the serving model verifying proposals. |
| **Integrity-aware lifecycle** | Verifies model and projector identity, preserves a successfully loaded model's status, and saves startup preferences only after a successful load. |

### Larger models on constrained hardware

Power's model-admission implementation includes **2B, 4B, 12B, 26B-A4B MoE and 27B dense** policy paths as well as a generic GGUF path. The model size is not a fixed product restriction.

In a supported MoE/CPU–GPU configuration, selected experts can be held in system RAM while the GPU handles compatible portions of computation. An MoE model activates only a subset of its parameters per token, but the weights still require adequate storage and memory residency. Power estimates that capacity rather than claiming every large model will fit every PC.

For example, the [desktop model policy](apps/desktop/src-tauri/src/desktop_model_policy.rs) records a 26B-A4B MoE configuration with approximately 25.2B total and 3.8B active parameters, and earlier isolated RTX 5050 hybrid decode observations of 25.5–26.1 tokens/s. These are historical source-recorded development observations, **not a universal performance guarantee or a Beta 3 hardware benchmark**. Performance depends on the exact artifact, quantization, context, backend and machine.

SmartCore also contains CPU ISA detection, calibration and packed-kernel qualification logic; the public launcher retains the stock verified runtime path rather than enabling unqualified kernel variants. Power builds on the upstream [llama.cpp](https://github.com/ggml-org/llama.cpp) runtime; its contribution is the hardware-aware admission, orchestration, lifecycle and integration around inference.

[Model admission](packages/model-admission) · [Runtime selection](packages/runtime-select) · [Native model launcher](apps/desktop/src-tauri/src/llama.rs) · [GGUF metadata](apps/desktop/src-tauri/src/gguf_meta.rs) · [Resource checks](apps/desktop/src-tauri/src/provisioning.rs)

## SmartBridge — local, hybrid and cloud intelligence

| Mode | Execution path |
| --- | --- |
| **Local** | The loaded local model. After setup, inference can work offline; network-enabled tools are separate. |
| **Hybrid** | Start locally and review proposed cloud assistance according to routing policy, task needs, permissions and budget. |
| **Cloud** | Use a configured provider/model with your own credentials and approved requests. |

Connect **Sarvam, OpenRouter or Ollama Cloud** through **Model → Providers & routing**. A provider may receive the content you authorize and may charge for its requests. SmartBridge routing does not grant new tool permissions or automatically authorize disclosure of private data.

[Routing policy](apps/desktop/src-tauri/src/smartbridge_route.rs) · [SmartBridge adapter](packages/pai-harness-adapter/src/smartbridge.rs)

## Memory, knowledge and skills that survive model changes

- **Persistent Memory:** encrypted conversation history and task records, including local search over saved questions and replies. Semantic memory derives embeddings from conversation content, not a chat model's hidden state, and stores them encrypted.
- **Knowledge Engine:** document and source ingestion, evidence-backed retrieval, verification and indexed knowledge. Additional embedding/search assets may be required.
- **Persistent Skills Engine:** create, import, verify, reuse, export and revoke versioned procedures. The starter library includes **24 model-neutral core skills** covering research, documents, code, browser and desktop workflows, form filling, memory recall and task continuity.
- **Personalization:** store reviewed corrections, preferences and procedures independently of the current model.
- **Context offloading:** large tool results can be stored as encrypted records and retrieved in bounded chunks, reducing the need to reinsert entire outputs into the prompt.

Saved history is not an unlimited active context window. Recall depends on retrieval, the serving model and its context budget; only selected information is passed to an inference request.

[Memory](apps/desktop/src-tauri/src/semantic_memory.rs) · [Knowledge retrieval](packages/pai-harness-adapter/src/knowledge_retrieval.rs) · [Skills engine](apps/desktop/src-tauri/src/learning_skills.rs) · [Core skills](apps/desktop/src-tauri/skills/core) · [Context offloading](apps/desktop/src-tauri/src/tool_result_offload.rs)

## Private Learning Engine — consent-controlled LoRA / QLoRA

UnoOne separates learning about the user from changing model capability. Saving a conversation or indexing a document does not automatically turn it into training data.

1. Capture user corrections, verified procedures or explicitly permitted source material.
2. Prepare a provenance-linked training dataset, with deduplication, sensitive-data filtering and separated evaluation groups.
3. Check hardware, runtime integrity, training workload consent and model compatibility.
4. Train a local QLoRA adapter and convert it to a compatible GGUF LoRA sidecar.
5. Evaluate the candidate against its base model using the same conditions and deterministic checks.
6. Register and activate the adapter only after the required evaluation gates pass. Rejected or cancelled jobs do not become registered adapters.

The current enabled training backend is local **CUDA QLoRA**. Compatible base weights, the verified training worker, validation assets, eligible hardware and explicit consent must be provisioned separately.

[Training orchestrator](apps/desktop/src-tauri/src/training_job.rs) · [Dataset preparation](apps/desktop/src-tauri/src/learning_dataset.rs) · [Training backends](apps/desktop/src-tauri/src/training_backends.rs) · [Evaluation](apps/desktop/src-tauri/src/training_eval.rs)

## Universal Harness — from answers to verified actions

UnoOne connects model inference to a native execution and authority layer. Its available tools and permissions are independent of which model is selected.

- **Observe and act:** inspect permitted files, browser and desktop surfaces; use tools appropriate to the task and model's capabilities.
- **Bound authority:** typed tool contracts, explicit grants, scoped approvals and policy checks control consequential actions.
- **Verify results:** check actual outcomes and record task receipts; a model response alone is not proof of completion.
- **Continue work:** encrypted task checkpoints and ledgers support recovery and reconciliation after interruption, rather than blindly repeating uncertain actions.
- **SmartVM:** bounded WASI guest execution through a separate verified worker and controller. It is not a general-purpose Windows virtual machine or full host sandbox.

Try a small document or form task using disposable data and verify its result. Tool availability depends on policy, model support and required assets. Skills never grant permissions on their own.

[Harness runtime](vendor/inbharat-harness/crates/core) · [Desktop adapter](packages/pai-harness-adapter) · [Task checkpoint](apps/desktop/src-tauri/src/journal08.rs) · [SmartVM controller](packages/smartvm-controller) · [Capabilities guide](docs/CAPABILITIES.md)

## One workspace, separate intelligence and authority

```mermaid
flowchart TD
    U["User · Chat · Files · Tasks"] --> H["Universal Harness<br/>Permissions · Planning · Verification"]
    H --> B["SmartBridge<br/>Local / Hybrid / Cloud routing"]
    B --> L["SmartDeploy + SmartCore<br/>Compatible GGUF · Hardware-aware execution"]
    B --> C["Optional cloud provider<br/>Authorized requests only"]
    H <--> V["Encrypted Vault<br/>Memory · Knowledge · Skills · Task state"]
    V --> P["Private Learning Engine<br/>Consent · QLoRA · Evaluation"]
    P -. "Approved compatible adapter" .-> L
    H --> T["Scoped native tools / SmartVM worker"]
```

The local vault uses authenticated encryption (AES-256-GCM for new records), Argon2id password-based key derivation and domain-separated keys. Model files are separate from encrypted vault records; use trusted local storage and protect backups.

[Vault core](packages/vault-core) · [Privacy Guardian](packages/privacy-guardian) · [Capability contracts](packages/capability-contracts) · [Tool contracts](packages/tool-contracts)

## Public beta: evidence, not just promises

The release documentation records the following checks:

| Verification | Published result |
| --- | --- |
| Frontend tests | **1,049 passed** (877 standard + 172 mounted) |
| Native workspace, Beta 2 | **2,258 passed**, 28 ignored |
| Separate Harness suite | **364 passed** |
| Beta 3 conversation/document checks | **65 native tests passed** |
| Local CPU chat and vision | Verified with the E4B and 12B starter-model pairs |
| Model setup | Verified downloads, private copies, linked files, projector pins and interrupted-transfer recovery |
| Persistent history | Verified encrypted saves, cold restart, startup model preference and searching saved questions/replies |

See [complete beta coverage](docs/STATUS.md) for scope, excluded tests and live-check limitations. The standalone download provisions CPU inference; GPU paths require compatible runtimes, and the SmartVM worker, training, managed search and speech have separate prerequisites. WhatsApp pairing, live sends and certain web connection actions are gated out of this build.

## Research and intellectual property

UnoOne is developed by **InBharat AI**, part of **Uni Guru Technologies LLP**, Assam, India, building local-first personal AI and trustworthy capability adaptation.

| Research system | Indian provisional patent application |
| --- | --- |
| **SILT** — evidence-gated capability transfer and learning | **202631101454** |
| **PAI / Pocket AI** — portable private AI and device-resident state | **202631102427** |

These are provisional application numbers; no granted patent is claimed.

## Build, contribute and explore

Power uses **Rust and Tauri** for the native host and **React and TypeScript** for the desktop interface. The source is available for review, learning, testing and contributions under the applicable licenses.

- [Build and test from source](docs/BUILD.md)
- [Explore the architecture and tools](docs/CAPABILITIES.md)
- [Read the installation and recovery guide](docs/START.md)
- [Read the community contribution guide](CONTRIBUTING.md)
- [Report a reproducible issue](https://github.com/inbharatai/UnoOne-Power/issues/new/choose) or [join Discussions](https://github.com/inbharatai/UnoOne-Power/discussions)
- [Report security findings privately](SECURITY.md)

Testing a different PC? Share the Windows version, CPU/GPU, RAM range, model and quantization, context/cache settings, runtime version and observed load time or throughput. Do not include private prompts, paths, keys or vault records.

## License and attribution

The [**UnoOne Power Community License 1.0**](LICENSE) covers the original community-licensed work. You can use it, study it, report bugs and contribute through attributed source forks under its terms. Redistributing covered binaries, offering a hosted service or rebranding covered material requires permission. See [NOTICE.md](NOTICE.md) for scope, existing [Apache 2.0](LICENSE-APACHE) rights and other component licenses. Model weights and upstream runtime components retain their separate terms.

<p align="center">
  <img src="brand/unoone-power.svg" width="46" alt="UnoOne purple eye mark"><br>
  <strong>Built in Bharat, for AI on your terms.</strong><br>
  <a href="https://www.inbharat.ai">InBharat AI</a> &nbsp;·&nbsp; <a href="https://github.com/inbharatai/UnoOne-Mobile">UnoOne Mobile</a> &nbsp;·&nbsp; <a href="https://github.com/inbharatai/UnoOne-Power/wiki">Wiki</a>
</p>
