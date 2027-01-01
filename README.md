<p align="center">
  <img src="brand/header.svg" width="100%" alt="UnoOne Power by InBharat AI — private, model-agnostic personal AI for Windows">
</p>

<h1 align="center">AI That Adapts To The Hardware You Already Own.</h1>

<p align="center">
  <strong>A model-agnostic, hardware-adaptive personal AI workspace for Windows.</strong><br>
  Bring your own GGUF model. Run AI locally. Keep your knowledge, skills and memory. Connect cloud intelligence when you choose.
</p>

> [!IMPORTANT]
> **Source-available, not open source.** UnoOne Power is published under the [UnoOne Power Community License 1.0](LICENSE). You can read, study, test and contribute under those terms. Redistributing covered binaries, offering a hosted service, or rebranding covered material requires permission. See [NOTICE.md](NOTICE.md) for Apache 2.0 and other component licenses.
>
> **TODO (owner):** Explain in your own words why you chose this license.

> [!WARNING]
> **The Windows Beta 3 ZIP on GitHub is unsigned.** Microsoft Defender SmartScreen may show “Windows protected your PC” or block the app. Keep Windows protections enabled. Microsoft Store publisher verification is pending.
>
> [Check the ZIP’s SHA-256 checksum](docs/START.md) before extracting it. If the checksum differs or Windows blocks the app, stop and [get help](https://github.com/inbharatai/UnoOne-Power/issues/new/choose).

<p align="center">
  <a href="https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.3"><strong>Download Power for Windows</strong></a> &nbsp;·&nbsp;
  <a href="docs/START.md">Quick start</a> &nbsp;·&nbsp;
  <a href="#watch-unoone-in-action">Watch 2:22 walkthrough</a> &nbsp;·&nbsp;
  <a href="https://github.com/inbharatai/UnoOne-Power/wiki"><strong>Wiki & guides</strong></a> &nbsp;·&nbsp;
  <a href="#smartcore">SmartCore</a> &nbsp;·&nbsp;
  <a href="#smartdeploy">SmartDeploy</a> &nbsp;·&nbsp;
  <a href="#smartbridge">SmartBridge</a> &nbsp;·&nbsp;
  <a href="docs/PRIVACY.md">Privacy & network</a> &nbsp;·&nbsp;
  <a href="docs/VAULT_BACKUP.md">Vault backup</a> &nbsp;·&nbsp;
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
> **Windows Beta 3 · v0.1.0-beta.3 · Windows x64 · unsigned.** The downloadable app does not bundle model weights or credentials. SmartDeploy provisions a verified CPU runtime and either the recommended starter models or your own compatible local GGUF. GPU runtimes, training, managed search, speech and SmartVM require the relevant additional assets. See [tested capabilities and release limits](docs/STATUS.md). Local chat, vault storage and consent-gated CUDA QLoRA training are described in this README; the GGUF LoRA adapter is not shipped in the ZIP. Network use is listed in [Privacy and network](docs/PRIVACY.md).

![UnoOne Power chat workspace with local runtime status, prompt suggestions and attachment controls](docs/assets/chat.png)

*UnoOne Power workspace from an earlier build, shown after local setup.*

## Watch UnoOne in action

<p align="center">
  <a href="https://www.inbharat.ai/unoone/demo">
    <img src="https://www.inbharat.ai/unoone/unoone-demo-poster.jpg" alt="Watch the official UnoOne product walkthrough — 2 minutes 22 seconds" width="720">
  </a>
</p>

**[▶ Watch the full 2:22 walkthrough](https://www.inbharat.ai/unoone/demo)** · [Open MP4 directly](https://www.inbharat.ai/unoone/unoone-demo.mp4) · [Compare with current status](https://www.inbharat.ai/status)

See the private workspace, local models, hardware-aware execution, memory, context offloading and permission-controlled actions. The official viewing page includes chapters, English captions and a full transcript.

*Historical Windows and Android development captures from October 2026; the footage includes internal measurements and future plans. For current public beta availability and prerequisites, see [release coverage](docs/STATUS.md).*

## Why UnoOne Power?

- **Bring your own AI.** Use compatible GGUF models rather than a fixed model catalogue, or connect your own supported cloud provider.
- **Make existing hardware more useful.** Hardware-aware model admission, adaptive context and cache settings, CPU/GPU execution paths and Mixture-of-Experts (MoE) placement help accommodate larger models within available resources.
- **Keep your AI's working memory.** Conversations, evidence, preferences, verified skills and task records live separately from the serving model in the local encrypted vault.
- **Go beyond chat.** The Universal Harness connects model reasoning to permission-scoped tools and verifiable task execution.
- **Learn under your control.** The Private Learning Engine separates retrieval, corrections, skills, training consent, adapter evaluation and activation.
- **Maintain control of your AI state.** PAI separates personal identity and records from model weights, with explicit portability and peer-exchange paths.

**Explore the engineering:** [Hardware and deployment](#smartdeploy) · [CPU/GPU/MoE](#smartcore) · [Local–cloud intelligence](#smartbridge) · [Memory & skills](#memory-knowledge-and-skills-that-survive-model-changes) · [SILT learning](#private-learning-engine--silt-lora-and-qlora) · [Verified actions](#universal-harness--from-answers-to-verified-actions) · [PAI portability](#pai--portable-personal-ai) · [Full innovation map](#the-innovation-map)

## Get started

> [!WARNING]
> The GitHub ZIP is unsigned. SmartScreen may warn you or block Power. Keep Windows protections enabled. If the checksum differs or Windows blocks the app, stop and [get help](https://github.com/inbharatai/UnoOne-Power/issues/new/choose).

**1. Install Power.** [Download the Windows Beta 3 ZIP (`v0.1.0-beta.3`) and SHA-256 checksum](https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.3), [verify the archive](docs/START.md), extract it and open `UnoOne-Power.exe`. Create your local vault. Microsoft Edge WebView2 is required.

**2. Choose your own local model or use the guided setup.**

| Bring your own GGUF | Guided first-time setup |
| --- | --- |
| Open **Model → Local models**, expand **Already have a GGUF? Install or verify the CPU runtime separately**, and select **Install or verify CPU runtime**. Under **Available Models → Add a local model**, select a compatible chat GGUF or a folder, then choose **Add model**. Copy the files into Power's private storage or link them in place. | Open **Set up a local model**. SmartDeploy checks your machine and offers verified downloads of Gemma 4 E4B (5.97 GB) or 12B (7.84 GB), including matching vision files. These are convenient starter choices, **not required models**. |

**3. Load and use the model.** Choose **Load Model**, or the SmartDeploy **Install … and load** button for the guided setup. Power checks the artifact and available resources before starting it. Select **Local**, ask a question and try working with a disposable test document.

**4. Return to your work.** In **Memory → Conversations**, search a saved question or reply and reopen its conversation. On a trusted Windows account, you can separately opt in to **Unlock with Windows** and **Load and use at startup**. Back up the vault with **Lock → Create encrypted backup**, then **Back up and test password** if you need a restorable copy. See [vault backup and restore](docs/VAULT_BACKUP.md).

[Full setup, import, offline installation and recovery guide](docs/START.md) · [Bring your own GGUF](docs/START.md#already-have-a-gguf-or-working-offline) · [Privacy and network](docs/PRIVACY.md) · [Vault backup](docs/VAULT_BACKUP.md) · [Android companion](https://github.com/inbharatai/UnoOne-Mobile)

## SmartDeploy

**The deployment, admission and model-lifecycle engine.** SmartDeploy decides whether a requested model can run on the current machine, acquires or registers the artifacts, verifies their identity, then initiates the admitted runtime configuration. It does not assume that one model family or one GPU fits every user.

![SmartDeploy device probe and compatibility-aware model admission flow](docs/assets/architecture/smartdeploy.svg)

**How it works**

1. **Assess the device.** Collect total and available RAM, usable storage, CPU and installed runtime information, and measured VRAM where supported. Recheck resources at model load rather than trusting a stale estimate.
2. **Register your model.** Accept a compatible local chat GGUF file or folder, either by copying it into private storage or by linking its existing path. The guided Gemma downloads are optional starter choices; arbitrary compatible names enter the generic admission path.
3. **Calculate real memory needs.** Account for weights, projector, KV cache, runtime reserve and current allocation headroom. Model metadata, not a hard-coded parameter-count label, helps determine the feasible configuration.
4. **Admit, adjust or refuse.** Try an appropriate context/cache fallback when possible. If the artifact and required working state cannot fit, report the reason rather than pretending the model can run.
5. **Manage the lifecycle.** Verify the bytes, start the actual compatible backend, check serving identity, switch or unload models, and save a startup preference only after a successful launch. Managed downloads support integrity checks and recovery of interrupted transfers. Installed models and the active serving model are separate states; a failed switch does not silently claim the new model is ready.

[Model Manager](apps/desktop/src/src/components/ModelManager.tsx) · [Device probe](apps/desktop/src-tauri/src/provisioning_probe.rs) · [Model admission](packages/model-admission) · [Measured resource checks](apps/desktop/src-tauri/src/provisioning.rs)

## SmartCore

**The hardware-adaptive inference and runtime-selection architecture.** SmartCore is designed to make the most of the CPU, system RAM and supported GPU resources a user already owns. Together with UnoOne's native model launcher and model admission policy, it controls execution placement, context sizing, runtime configuration and optimization selection on top of the upstream [llama.cpp](https://github.com/ggml-org/llama.cpp) inference engine.

![SmartCore CPU and GPU placement, MoE experts and adaptive context](docs/assets/architecture/smartcore.svg)

*Illustrative execution paths. Actual layer, attention and cache placement follows the installed backend, available resources and selected configuration.*

### What SmartCore optimizes

- **CPU-only inference:** a compatible model can run without a dedicated GPU.
- **CPU–GPU hybrid execution:** select GPU-layer placement (`-ngl`) and leave the remaining weights/compute on CPU where appropriate. CUDA and Vulkan runtime selection paths are part of the source; the corresponding runtime must be present.
- **MoE expert offloading:** GGUF-declared expert metadata can trigger CPU expert placement (`--cpu-moe`). Supported hybrid configurations can keep expert weights in RAM while using GPU resources for compatible portions of compute.
- **Adaptive context:** derive the trained context ceiling from the artifact and adjust the requested context based on measured memory capacity.
- **KV-cache optimization:** use `q8_0` or `q4_0` cache formats and compatible flash-attention settings to reduce memory pressure.
- **Verified speculative decoding:** prompt-lookup speculation and compatible draft-model decoding, with proposals verified by the serving model.
- **CPU instruction-aware selection:** CPU ISA detection, calibration, bounded packed-weight accounting and kernel qualification logic are included. Optimized kernel admission is tied to model/runtime identity and eligibility; the public launcher retains the stock verified path rather than enabling unqualified variants.
- **Load, unload and switch:** the native server lifecycle frees or reassigns inference resources on unload/switch, independently of the persistent workspace. Linked model storage avoids unnecessary weight copies; weights on disk are not a substitute for working RAM/VRAM.

### Making larger MoE and dense models practical on constrained hardware

Power's implemented model policy includes **2B, 4B, 12B, 26B-A4B MoE and 27B dense** paths, plus a generic path for compatible user-provided GGUFs.

Why MoE is especially useful: only a subset of expert parameters activates per token. With adequate system RAM and a compatible hybrid backend, CPU expert placement can reduce pressure on limited VRAM. It does not eliminate the need to store and accommodate the model's weights.

The [desktop model policy](apps/desktop/src-tauri/src/desktop_model_policy.rs) records a 26B-A4B MoE configuration with approximately **25.2B total and 3.8B active parameters**, and earlier isolated RTX 5050 hybrid decode observations of **25.5–26.1 tokens/s**. These are historical source-recorded development observations, not a universal performance guarantee or a Beta 3 hardware benchmark. Results depend on the exact model, quantization, context, backend and hardware.

[Runtime selection](packages/runtime-select) · [SmartCore calibration logic](packages/runtime-select/src/smartcore.rs) · [Native model launcher](apps/desktop/src-tauri/src/llama.rs) · [GGUF metadata and context estimation](apps/desktop/src-tauri/src/gguf_meta.rs)

## SmartBridge

**The universal local–cloud AI adapter and intelligent routing engine.** SmartBridge connects the local inference runtime and compatible cloud providers to the same UnoOne workspace, without transferring ownership of the user's memory, tools or permissions to a model provider.

![SmartBridge local-first routing and scoped cloud handoff](docs/assets/architecture/smartbridge.svg)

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

![Persistent vault, workspace and compatible model switching](docs/assets/architecture/memory-skills.svg)

- **Persistent Memory:** encrypted conversation history and task records, including local search over saved questions and replies. Semantic memory derives embeddings from conversation content, not a chat model's hidden state, and stores them encrypted.
- **Knowledge Engine:** document and source ingestion, evidence-backed retrieval, verification and indexed knowledge. Additional embedding/search assets may be required.
- **Persistent Skills Engine:** create, import, verify, reuse, export and revoke versioned procedures. The starter library includes **24 model-neutral core skills** covering research, documents, code, browser and desktop workflows, form filling, memory recall and task continuity.
- **Personalization:** store reviewed corrections, preferences and procedures independently of the current model.
- **Context offloading:** large tool results can be stored as encrypted records and retrieved in bounded chunks, reducing the need to reinsert entire outputs into the prompt.
- **Model-independent continuity:** the host distinguishes a fresh request from a follow-up, retrieves relevant prior turns, and retains an active task's original user goal across interruptions or model changes. Completion is tied to the host's task-specific verifier.
- **Progressive skill reuse:** learned procedures move through a proposed → verified → revoked lifecycle; verification binds structural checks and explicit human attestation to the exact procedure. Skill instructions are not executable authority.

Saved history is not an unlimited active context window. Recall depends on retrieval, the serving model and its context budget; only selected information is passed to an inference request.

[Memory](apps/desktop/src-tauri/src/semantic_memory.rs) · [Knowledge retrieval](packages/pai-harness-adapter/src/knowledge_retrieval.rs) · [Skills engine](apps/desktop/src-tauri/src/learning_skills.rs) · [Core skills](apps/desktop/src-tauri/skills/core) · [Context offloading](apps/desktop/src-tauri/src/tool_result_offload.rs) · [Conversation continuity](apps/desktop/src-tauri/src/continuity.rs) · [Active task ledger](apps/desktop/src-tauri/src/active_task.rs)

## Private Learning Engine — SILT, LoRA and QLoRA

SILT is InBharat AI's research architecture for evidence-gated capability transfer. UnoOne's implemented Private Learning Engine applies consent, provenance, evaluation and controlled adapter registration to local learning. UnoOne separates learning about the user from changing model capability. Saving a conversation or indexing a document does not automatically turn it into training data.

![SILT consent, QLoRA, evaluation and adapter activation gates](docs/assets/architecture/silt.svg)

1. Capture user corrections, verified procedures or explicitly permitted source material.
2. Prepare a provenance-linked training dataset, with deduplication, sensitive-data filtering and separated evaluation groups.
3. Check hardware, runtime integrity, training workload consent and model compatibility.
4. Train a local QLoRA adapter and convert it to a compatible GGUF LoRA sidecar.
5. Evaluate the candidate against its base model using the same conditions and deterministic checks.
6. Register and activate the adapter only after the required evaluation gates pass. Rejected or cancelled jobs do not become registered adapters.

The learning system also includes an authorized-source inbox with revisions, exact duplicate rejection and near-duplicate review when embeddings are available; a separate corrections/preferences lane; and an overfit tripwire that flags collapsed training loss. Held-out evaluation and leak/injection checks are distinct from training loss. A lower loss is not proof of privacy or a better personal model.

The current enabled training backend is local **CUDA QLoRA**. Compatible base weights, the verified training worker, validation assets, eligible hardware and explicit consent must be provisioned separately.

[Training orchestrator](apps/desktop/src-tauri/src/training_job.rs) · [Dataset preparation](apps/desktop/src-tauri/src/learning_dataset.rs) · [Training backends](apps/desktop/src-tauri/src/training_backends.rs) · [Evaluation](apps/desktop/src-tauri/src/training_eval.rs) · [Learning inbox](apps/desktop/src-tauri/src/learning_inbox.rs) · [Overfit tripwire](apps/desktop/src-tauri/src/training_tripwire.rs)

## Universal Harness — from answers to verified actions

UnoOne connects model inference to a native execution and authority layer. Its available tools and permissions are independent of which model is selected.

- **Observe and act:** inspect permitted files, browser and desktop surfaces; use tools appropriate to the task and model's capabilities.
- **Bound authority:** typed tool contracts, explicit grants, scoped approvals and policy checks control consequential actions.
- **Verify results:** check actual outcomes and record task receipts; a model response alone is not proof of completion.
- **Continue work:** encrypted task checkpoints and ledgers support recovery and reconciliation after interruption, rather than blindly repeating uncertain actions.
- **Specialist agents:** compose scoped sub-agents and save named reusable agent contracts. The persistent registry validates audited tool IDs at saving and spawning; an agent cannot grant itself new capabilities.
- **SmartVM:** bounded WASI guest execution through a separate verified worker and controller. It is not a general-purpose Windows virtual machine or full host sandbox.
- **Multimodal and desktop workflows:** supported model/projector vision, local OCR, file/document handling, browser and permission-scoped Windows desktop operations. Voice and other optional assets require separate setup; actual tool access depends on permissions and release policy.

### SmartVM — bounded guest execution

![SmartVM scoped worker execution and verification](docs/assets/architecture/smartvm.svg)

SmartVM separates bounded guest execution from the desktop agent's ordinary host operations. The guest runtime exposes constrained input/output and resource limits, with no implicit filesystem or network capabilities. The host requires the separate verified worker and appropriate containment; SmartVM does not provide arbitrary Windows application virtualization.

Try a small document or form task using disposable data and verify its result. Tool availability depends on policy, model support and required assets. Skills never grant permissions on their own.

[Harness runtime](vendor/inbharat-harness/crates/core) · [Desktop adapter](packages/pai-harness-adapter) · [Task checkpoint](apps/desktop/src-tauri/src/journal08.rs) · [SmartVM controller](packages/smartvm-controller) · [Capabilities guide](docs/CAPABILITIES.md) · [Persistent agent registry](apps/desktop/src-tauri/src/agent_registry.rs) · [Desktop control](apps/desktop/src-tauri/src/desktop_control.rs) · [Local OCR](apps/desktop/src-tauri/src/portable_ocr.rs)

## PAI — Portable Personal AI

**Personal intelligence belongs to the user, not to the serving model.** PAI is the model-independent architecture underlying UnoOne's portable state, personal agent identity, permissions and task continuity.

![PAI selected peer exchange, local vaults and separate authority](docs/assets/architecture/pai.svg)

- **Portable personal state:** encrypted vault records and interoperable cross-platform record formats separate a person's task history and preferences from a particular GGUF or API. Vault recovery and Windows unlock are separate, explicit paths.
- **Personal agent identity and causal task ledger:** stable vault-bound identity, versioned task/persona contracts, idempotent mutations and explicit review. Hydrating a remote record does not make it an authorized action or manufacture a verified receipt.
- **Local peer exchange:** the source implements explicitly approved fingerprint-pinned mutual TLS 1.3 LAN exchange, selected records and a conflict-aware V2 shared ledger. The Power public beta restricts the peer identity, pairing and transfer commands to qualification builds; do not interpret this as automatic device synchronization in the downloadable app.
- **UnoPack:** owner-controlled portable JSON export with content hashes and read-only comparison of an incoming pack. Excludes protected credentials and device keys. Exports are plaintext and need user-controlled storage; checksums detect corruption, not writer authenticity.
- **Data Fabric:** a typed, vault-backed source catalog with separate retrieve/train/sync/export purposes, provenance and deletion semantics. Implemented behind an explicit configuration flag, off by default. Access to a source is not permission to train on or export it.

[Vault interoperability](packages/vault-core/tests/cross_platform_vectors.rs) · [Personal-agent runtime](packages/personal-agent-runtime) · [Peer sync](packages/local-peer-sync) · [Power peer boundary](apps/desktop/src-tauri/src/peer_sync.rs) · [UnoPack](apps/desktop/src-tauri/src/unopack_commands.rs) · [Data Fabric](apps/desktop/src-tauri/src/data_fabric.rs)

## Privacy Guardian — authority outside the model

UnoOne makes consequential actions subject to host-owned policy rather than relying on the model to police itself. The Privacy Guardian provides deterministic allow/warn/block decisions over typed native inputs; warnings must be acknowledged for the corresponding action fingerprint, and blocked actions are not unlocked by model instructions. Local risk checks cover suspicious destinations, secrets, untrusted content and high-impact actions; connector egress policies can bound consented hosts, bytes and request ceilings.

The Guardian checks are structural and local, not a promise to identify every threat or a substitute for OS security. Its source includes a pinned synthetic evaluation corpus and native enforcement hooks. [Privacy Guardian contracts and corpus](packages/privacy-guardian) · [Tool contracts](packages/tool-contracts) · [Capability authority](packages/personal-agent-contracts/src/authority.rs)

## The innovation map

The innovation is the **integration of complementary mechanisms at different layers**: inference placement manages compute; memory manages durable state; the Harness owns authority and verification; the learning engine governs changes to model behavior. These are kept separate even when they cooperate on a single task.

| Engineering mechanism | What it contributes |
| --- | --- |
| **SmartDeploy — hardware admission** | Metadata-based GGUF registration, live resource checks, verified artifacts, recoverable provisioning and lifecycle control. |
| **SmartCore — constrained inference** | CPU-only and compatible CPU/GPU split, MoE CPU expert offload, adaptive context, KV-cache quantization, verified speculative decoding and qualification-aware CPU optimization. |
| **SmartBridge — hybrid intelligence** | Capability-aware local-first routing, provider adapters, scoped payload approvals, spending limits, advisory cloud planning and local continuation. |
| **Context efficiency** | Encrypted tool-output spillover, bounded retrieval and [adaptive compaction](vendor/inbharat-harness/crates/core/src/innovation/compaction/adaptive_compaction.rs) with typed checkpoints. |
| **Progressive disclosure & graceful degradation** | [Skills/tools on demand](vendor/inbharat-harness/crates/core/src/innovation/disclosure/progressive_disclosure.rs), [capability-tier limits](vendor/inbharat-harness/crates/core/src/innovation/degradation/graceful_degradation.rs) and safe fallback mechanisms for smaller models. |
| **Semantic ISA and information-flow controls** | [Typed semantic instructions](vendor/inbharat-harness/crates/core/src/innovation/isa/semantic_isa.rs), dependency and security-context tracking, and [taint/provenance flow rules](vendor/inbharat-harness/crates/core/src/innovation/taint/taint_tracker.rs) in the Harness innovation modules. |
| **Failure governance & transactions** | [Typed failures, bounded retries and circuit breakers](vendor/inbharat-harness/crates/core/src/innovation/failure/failure_governance.rs); [transaction boundaries and rollback metadata](vendor/inbharat-harness/crates/core/src/innovation/transaction/transaction_boundary.rs) for supported operations. Not all external side effects are reversible. |
| **Harness-native routing & data flywheel** | [Step-level router state, cost and performance records](vendor/inbharat-harness/crates/core/src/innovation/routing/harness_router.rs) and [structured execution traces](vendor/inbharat-harness/crates/core/src/innovation/flywheel/data_flywheel.rs) for evidence-driven improvement; not unrestricted automatic training. |
| **Persistent workspace** | Model-independent conversations, verified skills, governed knowledge, user corrections, contextual retrieval, reusable specialist agents and task continuity. |
| **SILT / Private Learning** | Authorized data staging, provenance, local QLoRA, compatible adapter conversion, independent evaluation and gated activation. |
| **Universal Harness & SmartVM** | Native tool authority, observation and verified outcomes, recoverable task receipts, optional bounded WASI guest execution. |
| **PAI, UnoPack & Data Fabric** | User-controlled encrypted personal state, explicit portable exports, selected peer exchange, purpose-scoped data catalog. |
| **Privacy Guardian** | Host-owned risk checks, fingerprint-bound acknowledgment, scoped egress and untrusted-data handling. |

The [Harness innovation source](vendor/inbharat-harness/crates/core/src/innovation) contains concrete modules for context offload, compaction, disclosure, degradation, semantic instructions, taint tracking, transactions, routing, failure governance and the data flywheel. This is an implementation map, not a claim that every module executes in every default desktop workflow or that each is independently benchmarked. See the [public beta coverage](docs/STATUS.md) and [native architecture guide](docs/CAPABILITIES.md) for the release scope.

## One workspace, separate intelligence and authority

![UnoOne architecture separating inference, authority, memory and learning](docs/assets/architecture/architecture.svg)

The local vault uses authenticated encryption (AES-256-GCM for new records), Argon2id password-based key derivation and domain-separated keys. Model files are separate from encrypted vault records; use trusted local storage and protect backups. Backup copies stay encrypted; restore requires a sealed backup made with **Back up and test password**. See [vault backup and restore](docs/VAULT_BACKUP.md) and [privacy and network](docs/PRIVACY.md).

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
- [Read the privacy and network statement](docs/PRIVACY.md)
- [Read the vault backup and restore guide](docs/VAULT_BACKUP.md)
- [Read the community contribution guide](CONTRIBUTING.md)
- [Report a reproducible issue](https://github.com/inbharatai/UnoOne-Power/issues/new/choose) or [join Discussions](https://github.com/inbharatai/UnoOne-Power/discussions)
- [Report security findings privately](SECURITY.md)

### Official Wiki

The [UnoOne Power Wiki](https://github.com/inbharatai/UnoOne-Power/wiki) is the documentation hub for users, testers and contributors.

| Guide | What it covers |
| --- | --- |
| [First local chat](https://github.com/inbharatai/UnoOne-Power/wiki/First-local-chat) | Setup, loading your model and conversation history |
| [Harness and tools](https://github.com/inbharatai/UnoOne-Power/wiki/Harness-and-tools) | Tool execution and the Harness |
| [Privacy and routing](https://github.com/inbharatai/UnoOne-Power/wiki/Privacy-and-routing) | Local, hybrid and cloud routes |
| [Troubleshooting](https://github.com/inbharatai/UnoOne-Power/wiki/Troubleshooting) | Startup and model issues |
| [Beta status](https://github.com/inbharatai/UnoOne-Power/wiki/Beta-status) | Release coverage and availability |
| [Developer setup](https://github.com/inbharatai/UnoOne-Power/wiki/Developer-setup) | Build and reproduce tests |
| [Contributing and licensing](https://github.com/inbharatai/UnoOne-Power/wiki/Contributing-and-licensing) | Contribution and license guidance |

Testing a different PC? Share the Windows version, CPU/GPU, RAM range, model and quantization, context/cache settings, runtime version and observed load time or throughput. Do not include private prompts, paths, keys or vault records.

## License and attribution

UnoOne Power is **source-available, not open source**. The [**UnoOne Power Community License 1.0**](LICENSE) covers the original community-licensed work. You can use it, study it, report bugs and contribute through attributed source forks under its terms. Redistributing covered binaries, offering a hosted service or rebranding covered material requires permission. See [NOTICE.md](NOTICE.md) for scope, existing [Apache 2.0](LICENSE-APACHE) rights and other component licenses. Model weights and upstream runtime components retain their separate terms.

**TODO (owner):** Explain in your own words why you chose this license.

<p align="center">
  <img src="brand/unoone-power.svg" width="46" alt="UnoOne purple eye mark"><br>
  <strong>Built in Bharat, for AI on your terms.</strong><br>
  <a href="https://www.inbharat.ai">InBharat AI</a> &nbsp;·&nbsp; <a href="https://github.com/inbharatai/UnoOne-Mobile">UnoOne Mobile</a> &nbsp;·&nbsp; <a href="https://github.com/inbharatai/UnoOne-Power/wiki">Wiki</a>
</p>
