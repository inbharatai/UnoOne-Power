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

Build the UI **before** Cargo. The production executable embeds the UI. Keep the default `custom-protocol` and `smartbridge` features. Never enable bypass, developer tools or qualification features in a distributed binary. For a new local model see [START.md](START.md). Privacy and network notes are in [PRIVACY.md](PRIVACY.md). Vault backup is in [VAULT_BACKUP.md](VAULT_BACKUP.md). The CPU archive is pinned in [cpu_setup.rs](../apps/desktop/src-tauri/src/cpu_setup.rs). Managed download and embedding paths have independent trust requirements.

## Test

```powershell
python scripts/ci/check_windows_repo.py
python scripts/ci/check_repo_invariants.py
python -m unittest discover -s scripts/ci -p "test*.py"
npm --prefix apps/desktop/src test
cargo build --locked -p unoone-smartvm-runtime --bin unoone-smartvm-worker
cargo test --locked --workspace --no-fail-fast -- --test-threads=3
cargo test --manifest-path vendor/inbharat-harness/Cargo.toml --locked --workspace --no-fail-fast -- --test-threads=2
```

The [Windows workflow](../.github/workflows/desktop-ci.yml) checks contracts, production UI builds, current UI tests, the standalone Harness suite and workspace metadata on pushes and pull requests. A manual dispatch also builds the Windows SmartVM worker and runs the native suite. Build the worker first so the isolation tests can find its executable. Some tests are platform-specific. The standalone mounted tests use temporary directories, locked jsdom and mock IPC.

The normal test command includes all six mounted UI suites. To run those separately from `apps/desktop/src` use

```powershell
$cases = (Get-ChildItem tests/mounted/*.test.mjs).FullName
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

### Exercise the vision and startup paths

Put the exact E4B weights and matching projector from the [first-chat guide](START.md) together in a folder. Run this after setting the CPU ZIP path above. The test imports the pair into temporary private storage, verifies the digests and the startup selection, then asks the local server for an arithmetic result and the color of a generated blue square. Leave extra space for the copy. Set `$env:UNOONE_TEST_COPY = $null` to test a linked pair instead.

```powershell
$env:UNOONE_TEST_GGUF = (Resolve-Path .\gemma-4-E4B-it-Q4_K_M.gguf).Path
$env:UNOONE_TEST_GGUF_SHA256 = '85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87'
$env:UNOONE_TEST_VISION_SHA256 = 'ee01cba03fd9c71ea2ea722225d24a84f72e7197714367e550ef705ef8851bc6'
$env:UNOONE_TEST_COPY = '1'
cargo test --locked -p unoone-power cpu_setup::tests::local_answer -- --ignored --nocapture
$env:UNOONE_TEST_COPY = $null
$env:UNOONE_TEST_VISION_SHA256 = $null
```

## SmartDeploy download test

The opt-in native test downloads **13.81 GB** when its fixture location is empty. Use a suitable connection. It creates a separate private test folder, verifies each file and checks model registration and projector discovery. For an offline run, place all four pinned files under `SmartDeploy/e4b` and `SmartDeploy/12b` in the fixture directory first. See [the installer pins](../apps/desktop/src-tauri/src/cpu_setup/gemma.rs).

```powershell
$env:UNOONE_TEST_DEPLOY_ROOT = Join-Path $env:TEMP 'power-model-fixtures'
cargo test --locked -p unoone-power cpu_setup::gemma::tests::real_gemma_pair -- --ignored --nocapture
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
