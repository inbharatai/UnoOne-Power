# What runs inside UnoOne Power

Power uses the InBharat Harness for desktop conversations and tool execution. The desktop adapter connects it to models, knowledge, files, permissions and the encrypted vault. Choosing a model changes the inference provider. It does not grant that model new permissions.

## Follow a request through the code

| Step | Where to look | What to check |
| --- | --- | --- |
| Write a prompt | [Chat view](../apps/desktop/src/src/components/ChatView.tsx) | Read the context and route shown before sending. |
| Choose the execution path | [Desktop bridge](../apps/desktop/src-tauri/src/harness_bridge.rs) · [Harness runtime](../vendor/inbharat-harness/crates/core/src/runtime.rs) | Check task state, allowed actions, inputs and termination conditions. |
| Call a model | [Local adapter](../packages/pai-harness-adapter/src/llama_local.rs) · [SmartBridge](../packages/pai-harness-adapter/src/smartbridge.rs) | A local answer needs a loaded model. Provider requests need your own account and applicable approvals. |
| Use a tool | [Execution](../vendor/inbharat-harness/crates/core/src/execution.rs) · [Tool exchange](../vendor/inbharat-harness/crates/core/src/tool_exchange.rs) | Inspect the requested operation, target, approval and actual result. |
| Track a task | [Task ledger](../packages/pai-harness-adapter/src/task_ledger.rs) · [Task preview](../packages/pai-harness-adapter/src/task_preview.rs) | Check the recorded outcome and review any changes on disk. |
| Use local knowledge | [Knowledge retrieval](../packages/pai-harness-adapter/src/knowledge_retrieval.rs) · [Memory](../packages/pai-harness-adapter/src/memory.rs) | Source access, indexing, memory and training are separate decisions. |
| Explore built-in skills | [Core skills](../apps/desktop/src-tauri/skills/core) | Skills provide instructions. Execution still requires the applicable permissions. |

## What the public source includes

The Windows source comparison covered the desktop reference used for this beta. It found all **90 Harness Rust files**, **26 adapter Rust files**, **24 core skills** and their README, **156 desktop Rust files** and **73 desktop TypeScript and TSX files**. Two Harness files have anonymized test examples. Three others have test-only changes for explicit step limits and simulated read and write failures. A failed read can be reported back to the model. If a write may have happened and its result cannot be verified, the batch must stop. All adapter Rust files and skill documents matched the reference after text normalization. Desktop changes include the standalone installer, local model registration, projector verification and startup choices.

All 242 original desktop command entries remain in the [dispatcher](../apps/desktop/src-tauri/src/main.rs). Four commands support verified CPU installation, device assessment, model installation and cancellation. The public application uses a separate Windows profile and the original [release restrictions](../apps/desktop/src-tauri/src/beta_scope.rs).

These are source counts. A command may still require permission, suitable hardware or an additional runtime. The Windows download excludes private accounts, API keys, existing vaults and local training data. Model files come from the sources listed in the [setup guide](START.md). The optional SmartVM tool requires a verified worker and package manifest. Private search, speech and training have separate prerequisites.

## Test a small task

1. Create an empty test folder. Put a text file in it containing two fictional orders of 17 and 25 units.
2. With a local model running, ask Power to read that file and summarize the orders. Grant access only to the test folder if prompted.
3. Check that the total is 42 and that the answer identifies the source. Ask for a draft in chat first.
4. If the model supports tools, request a new file in the same folder. Check the proposed destination and the resulting file. A refusal or a preview alone does not establish that the file was written.
5. Repeat with a different model and compare the outcome. Use the [issue form](https://github.com/inbharatai/UnoOne-Power/issues/new?template=bug.yml) to report a reproducible difference with personal details removed.

See [tested paths and limitations](STATUS.md), [privacy and network](PRIVACY.md), [vault backup](VAULT_BACKUP.md) and [build instructions](BUILD.md).
