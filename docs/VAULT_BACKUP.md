# Vault backup and restore

This guide follows the Windows Beta 3 (`v0.1.0-beta.3`) backup and restore path in `apps/desktop/src-tauri/src/local_vault.rs`, `main.rs` and `UnlockScreen.tsx`. It covers the encrypted vault. It does not copy GGUF model files.

## What is encrypted

New vault records use AES-256-GCM. The vault password is turned into a key-encryption key with Argon2id (production parameters: 256 MiB memory, 3 iterations, parallelism 4) and that key wraps the vault master key. Domain keys are derived from the master key. See `packages/vault-core/src/crypto.rs`.

A backup is a copy of the encrypted vault files. It is not a second running replica. Model weights stay outside the vault; keep a separate copy of any GGUF you cannot download again.

## Before you start

- Keep your vault password and recovery words. A backup still needs an unlock method.
- Recovery words open a session. They do not replace a tested backup.
- **Unlock with Windows** is a convenience on a trusted Windows account. It is not a backup.
- UnoPack is a plaintext export. The Data Controls screen states that it is not a backup.

## Create a backup

1. Lock the vault. Backup is refused while the vault is unlocked.
2. On the lock screen, choose **Create encrypted backup** for a same-device copy, or **Back up and test password** after entering the vault password.
3. Power writes the copy under the app local-data `local-backups` folder, using a new folder name for each backup. The success message shows the full path.
4. Copy that folder to storage you control, on a different disk if you need protection against disk loss. The lock-screen copy stays on this device until you move it.

**Create encrypted backup** writes a completed encrypted copy. The lock screen states that an untested copy cannot be imported.

**Back up and test password** copies the vault, opens a temporary copy with your password, checks the records, and writes `RESTORE_V1.mac`. Only that sealed folder can be restored onto a new local installation.

The copier refuses a vault larger than 2 GiB and asks for an offline filesystem backup instead.

## Restore onto a new installation

Restore is available only when this installation has no vault yet.

1. Install Power and open it so the first screen is **Create your local vault**.
2. Choose **Restore from backup**.
3. Enter the full path of a folder made with **Back up and test password**, and the original vault password.
4. Confirm that you will keep the original installation offline and use only this copy.
5. Choose **Verify and restore**. Power authenticates the seal, copies the vault into this installation, and reports how many records were authenticated.
6. Unlock with the original password.

Restore does not replace an existing vault. It does not restore models or apps. Use a local drive folder, not a network or device path.

## If restore is refused

| Message or situation | What the code requires |
| --- | --- |
| Restore is unavailable while a vault is open | Lock or use a fresh installation with no vault. |
| Select a backup made with Back up and test password | The folder must contain `RESTORE_V1.mac`. An untested **Create encrypted backup** copy cannot be restored. |
| Backup authentication failed | Keep the original backup. Check the password and that the folder was not altered. |
| Restore requires a new installation | This profile already has a vault or an interrupted creation. |

## Related guides

- [First local answer](START.md)
- [Privacy and network](PRIVACY.md)
- [Beta coverage](STATUS.md)
