# What this beta covers

The target is **Windows x64** with WebView2. This page distinguishes the default downloadable application from source modules that require further setup.

| Area | What you can try | Important limits |
| --- | --- | --- |
| Local chat | Create a local vault, install the CPU runtime and register a GGUF | Model fit, speed and tool calling depend on your PC and weights. |
| Providers | Review Local, Hybrid and Cloud routing in Model Manager | Live provider calls require your own compatible account, approved routing and network access. Usage can incur provider charges. |
| Memory | Keep local records in the vault and reopen it | No promise of identical recall across local, hybrid and cloud routes. Search and embeddings can need additional assets. |
| Knowledge and tools | Review files and permission requests, inspect tool results | Stay with disposable files during beta. Tool availability depends on policy and model capability. The separate managed SmartVM worker is outside the standalone ZIP. |
| SmartDeploy | Inspect model inventory and device recommendations | The public CPU installer and user GGUF path are the documented setup. Managed catalogs require separate publisher trust and availability. |
| Training | Inspect local training code and admission checks | Base weights, training worker, validation assets, compatible hardware and approval are separate. No training runtime ships here. |
| Voice and vision | Review the source and controls | The ZIP omits speech assets and projectors. A text GGUF alone does not enable them. |
| WhatsApp and web connections | Review the integration source | Linking, live sends and certain web actions are gated out of this build. No QR pairing, automatic WhatsApp updates or live mail delivery are promised. |

## Windows beta checks

| Check | Outcome |
| --- | --- |
| Extracted download | The executable contains the built JS and CSS. A fresh Windows launch reached vault setup. |
| Live native inference | The production launcher registered Gemma 4 E2B Q4_K_M and served a loopback answer of **42** to *17 plus 25* using the short-answer settings. This test exercises the model server separately from the chat UI. |
| CPU installation | Verified archive, rejected invalid bytes, simulated a session lock during setup, rechecked existing files and refused changed files. |
| Active frontend suite | 869 passed, including three mounted CPU setup cases. |
| Native workspace | 2,249 passed, 25 ignored and three SmartVM tests initially failed because their worker was missing. After building that prerequisite the entire controller suite passed, including all three failures. |
| Repository checks | Eight Python tests passed. Desktop boundary and shared fixture checks passed. |

No claim of end-to-end coverage across every feature or computer. Run the [same checks](BUILD.md) with your own test data.

## Test scope

The current Windows checks run separately from six pre-existing mounted UI suites in `apps/desktop/src/tests/known-drift`. The older set is now runnable. On this build **123 checks passed and 42 failed** in that set. Failures include stale sidebar selectors and labels, cloud request and review expectations, model switching, cache, adapter and startup scenarios. Some are differences in screen text. Others still require functional investigation. Keep these failures in mind when evaluating the preview. [Reproduction commands](BUILD.md) are available to contributors.

No live cloud account, paid API request, messaging account, GPU combination, model training session or additional Windows machine is part of this qualification. The executable is unsigned. A green push workflow covers the automated checks listed in [BUILD.md](BUILD.md), with separate coverage for native and opt-in tests.

## Feedback

Report a problem through the [Windows issue form](https://github.com/inbharatai/UnoOne-Power/issues/new?template=bug.yml). Include the tag, Windows build, RAM range, CPU family and stage that failed. Replace paths and names with fictional ones. Report security issues [privately](../SECURITY.md).
