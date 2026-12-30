# Build and test on Windows x64

Use a short checkout path such as `C:\dev\UnoOne-Power`. Install the MSVC Rust toolchain, Visual Studio C++ Build Tools with the Windows SDK, Git, Node.js 24, Python 3.11+ and WebView2. The local build used Rust 1.93.0 and Node 24.13.0. Start PowerShell with the Visual Studio developer environment active. No Android SDK, private vault, vendor model bundle or API key is needed to compile.

## Build

```powershell
git clone https://github.com/inbharatai/UnoOne-Power.git
Set-Location UnoOne-Power
Set-Location apps\desktop\src
npm ci --ignore-scripts
npm run build
Set-Location ..\..\..
cargo build --locked --release -p unoone-power
node scripts/verify-frontend-embedded.mjs --dist apps/desktop/src/dist --exe target/release/unoone-power.exe --json
.\target\release\unoone-power.exe
```

Build the UI **before** Cargo. The production executable embeds the UI. Keep the default `custom-protocol` and `smartbridge` features. Never enable bypass, developer tools or qualification features in a distributed binary. For a new local model see [START.md](START.md). The CPU archive is pinned in [cpu_setup.rs](../apps/desktop/src-tauri/src/cpu_setup.rs). Managed download and embedding paths have independent trust requirements.

## Test

```powershell
python scripts/ci/check_windows_repo.py
python scripts/ci/check_repo_invariants.py
python -m unittest discover -s scripts/ci -p "test*.py"
npm --prefix apps/desktop/src test
cargo build --locked -p unoone-smartvm-runtime --bin unoone-smartvm-worker
cargo test --locked --workspace --no-fail-fast -- --test-threads=3
```

The [Windows workflow](../.github/workflows/desktop-ci.yml) checks contracts, production UI builds, current UI tests and workspace metadata on pushes and pull requests. A manual dispatch also builds the Windows SmartVM worker and runs the native suite. Build the worker first so the isolation tests can find its executable. Some tests are platform-specific. The standalone mounted tests use temporary directories, locked jsdom and mock IPC.

To examine the older, separately tracked UI suite, run the following in `apps/desktop/src`. See [STATUS.md](STATUS.md) for known failures.

```powershell
$cases = (Get-ChildItem tests/known-drift/*.test.mjs).FullName
node run-frontend-tests.mjs @cases
```

## Real CPU check

The following opt-in tests use a private temporary directory. They exercise installation, interrupted activation, re-verification, registration, the production llama.cpp launcher and a loopback completion. They consume several GB of memory and disk. Provide the exact [runtime and chat model](START.md) locally. Run from the repository root.

```powershell
$env:UNOONE_TEST_CPU_ZIP = (Resolve-Path .\llama-b13171-bin-win-cpu-x64.zip).Path
$env:UNOONE_TEST_GGUF = (Resolve-Path .\gemma-4-E2B-it-Q4_K_M.gguf).Path
$env:UNOONE_TEST_GGUF_SHA256 = '740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8'
cargo test --locked -p unoone-power cpu_setup::tests -- --include-ignored --test-threads=1
```

## Where to change things

| You want to work on | Start here |
| --- | --- |
| Chat, routing controls and setup | [React components](../apps/desktop/src/src/components) |
| Native IPC and lifecycle | [Tauri host](../apps/desktop/src-tauri/src/main.rs) |
| Local inference | [Model manager](../apps/desktop/src-tauri/src/llama.rs) · [Runtime selection](../packages/runtime-select) |
| Vault and persistence | [Vault core](../packages/vault-core) · [Local install](../apps/desktop/src-tauri/src/local_install.rs) |
| Tool permissions and execution | [Harness adapter](../packages/pai-harness-adapter) · [Tool contracts](../packages/tool-contracts) |
| Release checks | [Scripts](../scripts/ci) · [Contributor guide](../CONTRIBUTING.md) |
