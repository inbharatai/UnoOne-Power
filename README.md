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
  <a href="#smartcore">SmartCore</a> &nbsp;·&nbsp;
  <a href="#smartdeploy">SmartDeploy</a> &nbsp;·&nbsp;
  <a href="#smartbridge">SmartBridge</a> &nbsp;·&nbsp;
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

## SmartDeploy

**The deployment, admission and model-lifecycle engine.** SmartDeploy decides whether a requested model can run on the current machine, acquires or registers the artifacts, verifies their identity, then initiates the admitted runtime configuration. It does not assume that one model family or one GPU fits every user.

```mermaid
flowchart TD
    A["Choose a compatible GGUF<br/>Own file or recommended download"] --> I["Inspect artifact<br/>Architecture · size · context · expert count"]
    H["Measure device<br/>RAM · VRAM · CPU · disk · commit headroom"] --> F["Evaluate model fit"]
    I --> F
    F -->|Fits| V["Verify runtime, weights and optional projector"]
    F -->|Adjustable| R["Try smaller context / supported quantized cache"]
    R --> F
    F -->|Cannot fit| X["Explain refusal or choose a smaller model"]
    V --> L["Load model · verify serving identity"]
    L --> M["Ready · optional saved startup preference"]
```

**How it works**

1. **Assess the device.** Collect total and available RAM, usable storage, CPU and installed runtime information, and measured VRAM where supported. Recheck resources at model load rather than trusting a stale estimate.
2. **Register your model.** Accept a compatible local chat GGUF file or folder, either by copying it into private storage or by linking its existing path. The guided Gemma downloads are optional starter choices; arbitrary compatible names enter the generic admission path.
3. **Calculate real memory needs.** Account for weights, projector, KV cache, runtime reserve and current allocation headroom. Model metadata, not a hard-coded parameter-count label, helps determine the feasible configuration.
4. **Admit, adjust or refuse.** Try an appropriate context/cache fallback when possible. If the artifact and required working state cannot fit, report the reason rather than pretending the model can run.
5. **Manage the lifecycle.** Verify the bytes, start the actual compatible backend, check serving identity, switch or unload models, and save a startup preference only after a successful launch. Managed downloads support integrity checks and recovery of interrupted transfers.

[Model Manager](apps/desktop/src/src/components/ModelManager.tsx) · [Device probe](apps/desktop/src-tauri/src/provisioning_probe.rs) · [Model admission](packages/model-admission) · [Measured resource checks](apps/desktop/src-tauri/src/provisioning.rs)

## SmartCore

**The hardware-adaptive inference and runtime-selection architecture.** SmartCore is designed to make the most of the CPU, system RAM and supported GPU resources a user already owns. Together with UnoOne's native model launcher and model admission policy, it controls execution placement, context sizing, runtime configuration and optimization selection on top of the upstream [llama.cpp](https://github.com/ggml-org/llama.cpp) inference engine.

```mermaid
flowchart TD
    M["Admitted dense or MoE GGUF"] --> SC["SmartCore<br/>Runtime and placement selection"]
    SC -->|CPU selected or no compatible GPU runtime| CPU["CPU-only<br/>Weights and compute in system RAM"]
    SC -->|Compatible GPU runtime| HY["CPU–GPU execution"]
    HY --> RAM["System RAM / CPU<br/>CPU-resident layers · MoE experts"]
    HY --> GPU["GPU / VRAM<br/>Selected GPU layers · compatible attention/KV"]
    CPU --> CT["Adaptive context and KV-cache configuration"]
    RAM --> CT
    GPU --> CT
    CT --> O["Local inference output"]
```

*Illustrative execution paths. Actual layer, attention and cache placement follows the installed backend, available resources and selected configuration.*

### What SmartCore optimizes

- **CPU-only inference:** a compatible model can run without a dedicated GPU.
- **CPU–GPU hybrid execution:** select GPU-layer placement (`-ngl`) and leave the remaining weights/compute on CPU where appropriate. CUDA and Vulkan runtime selection paths are part of the source; the corresponding runtime must be present.
- **MoE expert offloading:** GGUF-declared expert metadata can trigger CPU expert placement (`--cpu-moe`). Supported hybrid configurations can keep expert weights in RAM while using GPU resources for compatible portions of compute.
- **Adaptive context:** derive the trained context ceiling from the artifact and adjust the requested context based on measured memory capacity.
- **KV-cache optimization:** use `q8_0` or `q4_0` cache formats and compatible flash-attention settings to reduce memory pressure.
- **Verified speculative decoding:** prompt-lookup speculation and compatible draft-model decoding, with proposals verified by the serving model.
- **CPU instruction-aware selection:** CPU ISA detection, calibration and packed-kernel qualification logic are included. The public launcher retains the stock verified path rather than enabling unqualified kernel variants.

### Making larger MoE and dense models practical on constrained hardware

Power's implemented model policy includes **2B, 4B, 12B, 26B-A4B MoE and 27B dense** paths, plus a generic path for compatible user-provided GGUFs.

Why MoE is especially useful: only a subset of expert parameters activates per token. With adequate system RAM and a compatible hybrid backend, CPU expert placement can reduce pressure on limited VRAM. It does not eliminate the need to store and accommodate the model's weights.

The [desktop model policy](apps/desktop/src-tauri/src/desktop_model_policy.rs) records a 26B-A4B MoE configuration with approximately **25.2B total and 3.8B active parameters**, and earlier isolated RTX 5050 hybrid decode observations of **25.5–26.1 tokens/s**. These are historical source-recorded development observations, not a universal performance guarantee or a Beta 3 hardware benchmark. Results depend on the exact model, quantization, context, backend and hardware.

[Runtime selection](packages/runtime-select) · [SmartCore calibration logic](packages/runtime-select/src/smartcore.rs) · [Native model launcher](apps/desktop/src-tauri/src/llama.rs) · [GGUF metadata and context estimation](apps/desktop/src-tauri/src/gguf_meta.rs)

## SmartBridge

**The universal local–cloud AI adapter and intelligent routing engine.** SmartBridge connects the local inference runtime and compatible cloud providers to the same UnoOne workspace, without transferring ownership of the user's memory, tools or permissions to a model provider.

```mermaid
flowchart TD
    U["User request + selected routing mode"] --> R["SmartBridge<br/>Task intent · capability · context · provider eligibility"]
    R -->|Local / adequate local path| L["Local model"]
    R -->|Eligible cloud assistance| G["Check vault authorization<br/>Provider scope · exact payload · request limits"]
    G -->|Approved within policy| C["Configured cloud provider<br/>Sarvam · OpenRouter · Ollama Cloud"]
    G -->|Missing, denied or changed| H["Hold or refuse cloud handoff"]
    C -->|Direct answer| A["Deliver response"]
    C -->|Optional advisory plan| L
    L --> A
    L --> T["Universal Harness<br/>Permission-scoped tools and verified execution"]
    T --> A
```

### Three execution modes

| Mode | Execution path |
| --- | --- |
| **Local** | The loaded local model. Inference can work offline after setup; network-enabled tools are separate. |
| **Hybrid** | Local-first by default. A verified capability deficit or measured context shortfall can trigger an eligible handoff; supported opt-in assistance policies may also propose cloud planning or extended assistance. |
| **Cloud** | The configured provider/model using the user's own credentials, with applicable approvals and request limits. |

### More than switching APIs

- **Provider abstraction:** connect Sarvam, OpenRouter or Ollama Cloud using your own key. Discover supported models and select the desired provider/model in **Model → Providers & routing**.
- **Intelligent route selection:** classify requests, inspect known model capabilities and context capacity, and determine whether local or eligible remote assistance is appropriate. A complex-sounding request alone is not proof that local inference cannot handle it.
- **Scoped cloud handoff:** the native gateway binds reviewed payloads to the authorized provider/model and checks current approval, request limits and relevant reservation policy. A missing or changed approval does not silently authorize dispatch.
- **Cloud planning, local execution:** where an eligible advisory workflow is explicitly enabled, a cloud model can supply bounded planning assistance, while the local Harness retains tool permissions, execution and outcome verification.
- **Return to local:** matched checkpoints allow eligible follow-up work to continue locally. Task records and the Harness guard against blindly replaying already-completed operations.
- **User control:** provider credentials, settings and routing policy are governed through the vault-backed host. A provider receives only data permitted by the applicable request policy and may charge for requests. No provider response can independently grant new local tool authority.

[Native gateway](apps/desktop/src-tauri/src/smartbridge_engine.rs) · [Routing policy](apps/desktop/src-tauri/src/smartbridge_route.rs) · [Vault-backed provider control](apps/desktop/src-tauri/src/smartbridge_store.rs) · [Bounded provider transport](apps/desktop/src-tauri/src/smartbridge_transport.rs)

## Memory, knowledge and skills that survive model changes

```mermaid
flowchart TD
    M1["Local model A"] <--> H["UnoOne workspace"]
    M2["Compatible model B or cloud provider"] <-->|"Only authorized request context"| H
    H <--> V["Encrypted persistent vault<br/>Conversations · Knowledge · Skills · Task records"]
    V --> R["Bounded, permission-aware retrieval"]
    R --> H
```

- **Persistent Memory:** encrypted conversation history and task records, including local search over saved questions and replies. Semantic memory derives embeddings from conversation content, not a chat model's hidden state, and stores them encrypted.
- **Knowledge Engine:** document and source ingestion, evidence-backed retrieval, verification and indexed knowledge. Additional embedding/search assets may be required.
- **Persistent Skills Engine:** create, import, verify, reuse, export and revoke versioned procedures. The starter library includes **24 model-neutral core skills** covering research, documents, code, browser and desktop workflows, form filling, memory recall and task continuity.
- **Personalization:** store reviewed corrections, preferences and procedures independently of the current model.
- **Context offloading:** large tool results can be stored as encrypted records and retrieved in bounded chunks, reducing the need to reinsert entire outputs into the prompt.

Saved history is not an unlimited active context window. Recall depends on retrieval, the serving model and its context budget; only selected information is passed to an inference request.

[Memory](apps/desktop/src-tauri/src/semantic_memory.rs) · [Knowledge retrieval](packages/pai-harness-adapter/src/knowledge_retrieval.rs) · [Skills engine](apps/desktop/src-tauri/src/learning_skills.rs) · [Core skills](apps/desktop/src-tauri/skills/core) · [Context offloading](apps/desktop/src-tauri/src/tool_result_offload.rs)

## Private Learning Engine — SILT, LoRA and QLoRA

SILT is InBharat AI's research architecture for evidence-gated capability transfer. UnoOne's implemented Private Learning Engine applies consent, provenance, evaluation and controlled adapter registration to local learning. UnoOne separates learning about the user from changing model capability. Saving a conversation or indexing a document does not automatically turn it into training data.

```mermaid
flowchart TD
    D["Approved corrections · verified skills · permitted sources"] --> C["Consent + dataset preparation"]
    C --> T["Hardware / runtime admission + QLoRA"]
    T --> A["Convert candidate adapter to GGUF LoRA"]
    A --> E{"Compare against base model<br/>Evaluation and safety gates"}
    E -->|Pass| R["Register compatible adapter"]
    E -->|Fail or cancelled| X["Reject: no activation"]
```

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

### SmartVM — bounded guest execution

```mermaid
flowchart TD
    H["Universal Harness<br/>Authorized task and tool contract"] --> C["SmartVM controller<br/>Verified worker and manifest"]
    C --> W["Contained worker<br/>Bounded WASI module execution"]
    W --> O["Bounded output / failure result"]
    O --> V["Harness verification and task record"]
```

SmartVM separates bounded guest execution from the desktop agent's ordinary host operations. The guest runtime exposes constrained input/output and resource limits, with no implicit filesystem or network capabilities. The host requires the separate verified worker and appropriate containment; SmartVM does not provide arbitrary Windows application virtualization.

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
