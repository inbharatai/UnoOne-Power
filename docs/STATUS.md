# What this beta covers

The current download is **Windows Beta 3** (`v0.1.0-beta.3`) for **Windows x64** with WebView2. This page distinguishes the default downloadable application from source modules that require further setup.

| Area | What you can try | Important limits |
| --- | --- | --- |
| Local chat | Create a vault, choose a local model and optionally enable Windows unlock | Model fit, speed and tool calling depend on your PC and weights. |
| Providers | Review Local, Hybrid and Cloud routing in Model Manager | Live provider calls require your own compatible account, approved routing and network access. Usage can incur provider charges. |
| Memory | Search saved questions and replies in **Memory → Conversations** and open their original chats | No promise of identical recall across local, hybrid and cloud routes. Search and embeddings can need additional assets. |
| Knowledge and tools | Review files and permission requests, inspect tool results | Stay with disposable files during beta. Tool availability depends on policy and model capability. The separate managed SmartVM worker is outside the standalone ZIP. |
| SmartDeploy | Install Gemma 4 E4B, 12B or both, or register a compatible GGUF | One active selection at a time. Memory and disk checks apply. The managed search catalog has separate requirements. |
| Training | Inspect local training code and admission checks | Base weights, training worker, validation assets, compatible hardware and approval are separate. No training runtime ships here. |
| Voice and vision | Review the source and controls | SmartDeploy downloads the matching projector for each Gemma model. Speech assets are separate. Vision quality depends on the model and task. |
| WhatsApp and web connections | Review the integration source | Linking, live sends and certain web actions are gated out of this build. No QR pairing, automatic WhatsApp updates or live mail delivery are promised. |

## Windows beta checks

| Check | Evidence |
| --- | --- |
| Application | The public Beta 1 download reached new-vault setup. Beta 2 displayed optional Windows unlock for the same vault and registered E4B. All three SmartDeploy selections showed the expected size. The in-app E4B download completed with its vision file. Power started the private copy, reported a healthy local server and answered **42**, then **84** when asked to double the prior answer. Cloud inference was off. |
| Cold restart | Closed the locked app and confirmed process exit. Windows unlock reopened the vault and the saved E4B started automatically. Power restored two turns, included four recent messages and answered **80** when asked to subtract four from the prior answer. Both sidebar entries reopened. |
| Local inference | Gemma 4 E4B (private copy) and 12B (linked files) each answered *17 plus 25* with **42** and identified a blue square through the local CPU server with the matching vision projector. The test checked the model and projector pins used for startup. |
| SmartDeploy | Downloaded and verified 13.81 GB across both Gemma models and matching vision files in a temporary installation. Registered both. Tested the resume path separately. |
| Interrupted transfers | Restored the final 64 KiB of a real projector from its pinned source and verified the complete SHA-256. Rejected incorrect ranges, extra bytes, truncation and corrupt content. |
| CPU runtime | Verified the official archive and its installed files. Exercised a session lock during installation and refusal to replace conflicting runtime files. |
| Windows unlock | Tested opt-in after password verification and recovery-word confirmation, native Windows seal storage, one-use launch tickets and lock cancellation. |
| Frontend | **1,049 passed** across 877 standard tests and 172 mounted tests. Zero failures or skips. All six previously separate suites run under `npm test`. |
| Native workspace | 2,258 passed with 28 ignored in the full Beta 2 run after the projector fix. The subsequent conversation changes were checked separately against the chat memory and document suites. This includes 289 passing desktop Harness tests. The separate Harness suite passed all 364 tests. |
| Model and unlock regression tests | After the projector fix, 137 passed with four opt-in tests excluded. Includes private copy, link in place, low disk, interruption, repeat import, startup pins and refusal of changed or misplaced projectors. |
| Beta 3 desktop | Windows unlock and automatic model startup reopened an existing beta vault. Memory showed four saved exchanges, newest first, with local times. A partial question search, a reply search, expanding a long answer and the arithmetic search all worked. |
| Conversation history | 65 native chat memory and document tests passed. Covered encrypted saves, old and non-English matches, multiple pages, deleted threads, receipt filtering and sorting before truncation. The UI tests include late responses, refresh on chat completion, local time and unavailable vaults. |
| Repository | Eight Python tests, desktop boundary and contract checks passed. |

### What changed since Beta 2

Memory now opens with saved conversations ordered by time. Search reads questions and replies locally and can find an older match beyond the first page. **Vault search** keeps the previous broader search available. The provider indicator now says it is checking the route while the policy is being read. The model admission rules and the vault format are unchanged.

### What changed since Beta 1

The 42 failures in the older UI suites were a mixture of outdated test assumptions and missing behavior. Tests now use supported providers, current review disclosures, actual serving identities and realistic inventory states. Setup distinguishes a new vault from a failed start. A local GGUF can be copied into private storage or linked in place. For an external projector the launcher now checks registration, the selected model, same-folder discovery and a pinned digest. It saves a model preference only after successful loading and keeps a healthy model visible if a switch fails.

The [Harness and tools guide](CAPABILITIES.md) maps source coverage to runtime requirements. Automated tests use fixtures for external services. This run did not use a paid cloud API, send messages, train a model or validate every GPU, Windows system or possible tool action. The build is unsigned. [Build and test instructions](BUILD.md) separate the normal GitHub checks from native and live tests.

## Feedback

Report a problem through the [Windows issue form](https://github.com/inbharatai/UnoOne-Power/issues/new?template=bug.yml). Include the tag, Windows build, RAM range, CPU family and stage that failed. Replace paths and names with fictional ones. Report security issues [privately](../SECURITY.md).
