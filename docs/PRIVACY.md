# Privacy and network

This page describes network use and local storage for **Windows Beta 3** (`v0.1.0-beta.3`). It is based on the public source in this repository. It is not a legal privacy policy.

> **TODO (owner):** Publish a user-facing privacy policy in your own words if you want one for the Show HN post. This page only records what the code and current docs show.

## What this repository does not include

The Windows ZIP does not bundle model weights, provider credentials, an existing vault, or a trained GGUF LoRA adapter. Local training, when you provision the separate CUDA QLoRA worker and give consent, produces an adapter that stays outside the ZIP.

The desktop frontend `package.json` lists React, React DOM and the Tauri API. It does not list an analytics SDK. `tauri.conf.json` does not configure an updater plugin. The Harness metrics module states that telemetry export is not built in. A source search of this repository did not find Sentry, PostHog, Mixpanel, Amplitude, Crashlytics or an `inbharat.ai` update-check URL in the desktop app.

**TODO (owner):** Confirm whether any crash dump, Windows Error Reporting, or WebView2 diagnostic leaves the PC. That was not verified from this source tree.

## Local by default

- Vault records, conversations, skills and task history are stored in the local encrypted vault on this Windows profile.
- Local inference talks to the llama.cpp server on `127.0.0.1`.
- SmartDeploy’s device check measures RAM, disk and local runtime state on this PC.
- Conversation search in **Memory → Conversations** reads the unlocked vault on this computer.

Local chat can run offline after the runtime and model are already installed. Setup downloads, web search, browser tools and optional providers are separate network operations.

## Network destinations found in the code

These calls happen only when the matching feature is used.

| When | Destination | What the source shows |
| --- | --- | --- |
| CPU runtime setup, if the ZIP is not already beside the app | `https://github.com/ggml-org/llama.cpp/releases/download/b13171/llama-b13171-bin-win-cpu-x64.zip` | `cpu_setup.rs` downloads that pinned archive over HTTPS and checks size and SHA-256. |
| Guided Gemma setup | Hugging Face URLs pinned in `cpu_setup/gemma.rs` | Downloads the E4B or 12B GGUF and matching vision file, then verifies length and SHA-256. |
| Optional cloud providers | Sarvam, OpenRouter and Ollama Cloud endpoints in `smartbridge_transport.rs` | Uses **your** key after you connect a provider in **Model → Providers & routing**. The provider receives the request payload allowed by the current route and approval. |
| Recognized public questions | `https://www.google.com/search?q=…` built in `research09.rs` | The host builds the search URL from the current request text. Phrases such as “no web” block that path. |
| Browser and research tools | The site the tool opens | Browser navigation and page reads use the network when those tools run. |
| Optional Google account adapters in source | Google OAuth, Gmail and Calendar HTTPS endpoints in `personal-provider-adapters` | Present in source. Live qualification is not claimed here. |

**TODO (owner):** Confirm which of the Google account adapters, WhatsApp bridge and web-connection commands are reachable in the Windows Beta 3 ZIP. `beta_scope.rs` gates WhatsApp linking, live sends and certain web connection commands out of the default build. This page does not claim those gated paths run in the downloadable app.

## What a provider or website receives

- A cloud provider receives the request content allowed by the selected route, your key, and the provider’s own terms. Usage can incur charges.
- A Google search receives the query string built from the current request. This review found the URL constructed from that current message. It did not find code that appends earlier conversation turns to that URL.
- Hugging Face and GitHub receive a normal HTTPS download request for the pinned files. Those hosts can see the download, as with any file fetch.

## Training and memory

Saving a conversation or indexing a document does not by itself turn that material into training data. Local CUDA QLoRA training is consent-gated and needs separate weights, worker, validation assets and eligible hardware. The resulting GGUF LoRA adapter is not shipped in the ZIP.

## Peer sync, WhatsApp and exports

- Peer identity, pairing and transfer commands require a qualification-lab build (`peer_sync.rs`). The public beta is not automatic device synchronization.
- WhatsApp pairing and live sends are gated out of this Windows build (`docs/STATUS.md`, `beta_scope.rs`).
- UnoPack export is plaintext and is not a vault backup. See [VAULT_BACKUP.md](VAULT_BACKUP.md).

## Related guides

- [First local answer](START.md)
- [Beta coverage](STATUS.md)
- [Vault backup and restore](VAULT_BACKUP.md)
- [Security reporting](../SECURITY.md)
