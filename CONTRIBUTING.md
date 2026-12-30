# Build with us

A useful first contribution can be as small as a reproducible setup failure. Start with [the build guide](docs/BUILD.md), [beta limits](docs/STATUS.md) and the [issue tracker](https://github.com/inbharatai/UnoOne-Power/issues).

## Pick a test

* **Windows users** — Try the [first chat](docs/START.md) on a clean profile. Report CPU, RAM range, Windows version, model filename, where you got stuck and how long you waited.
* **Frontend developers** — Mount one component with a mocked Tauri boundary. Add a failure path alongside the success case. Never put a live provider key or a profile export in a fixture.
* **Rust developers** — Exercise cancellation, lock, restart and partial-write recovery with a fresh temporary directory. Avoid global machine settings and live accounts.
* **Writers** — Check the button labels and walkthrough on your own screen. Use a blank account for screenshots.

## Open a pull request

1. Read [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md). Fork under the applicable terms. Mark independent forks unofficial and retain attribution.
2. Branch from `main`. Keep the change focused and explain the user-visible outcome. Cover the issue with the smallest test that proves the fix.
3. Run the checks in [BUILD.md](docs/BUILD.md) that cover your change. Include commands, results and anything you could not test.
4. Describe whether the change adds a network destination, permission, stored field, executable or new dependency. Explain any migration or rollback.
5. Submit only work you have rights to contribute under the relevant component terms. Never attach a real vault, conversation database, provider key, pairing code or personal document.

Report suspected vulnerabilities through [private security reporting](SECURITY.md). Keep feedback respectful, specific and reproducible.
