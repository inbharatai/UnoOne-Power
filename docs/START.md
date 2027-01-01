# Your first local answer

> [!WARNING]
> **The Windows Beta 3 ZIP on GitHub is unsigned.** Microsoft Defender SmartScreen may show “Windows protected your PC” or block the app. Keep Windows protections enabled. Verify the ZIP before extracting it. If the checksum differs or Windows blocks the app, stop and [get help](https://github.com/inbharatai/UnoOne-Power/issues/new/choose).

[Download Windows Beta 3 (`v0.1.0-beta.3`)](https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.3) · [Known limits](STATUS.md) · [Privacy and network](PRIVACY.md) · [Vault backup](VAULT_BACKUP.md) · [Get help](https://github.com/inbharatai/UnoOne-Power/issues/new/choose)

Use a current Windows x64 PC with [Microsoft Edge WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/). Free memory and disk requirements vary with your chosen model. Start with a small model, close memory-intensive applications and use a local folder that you control.

The steps below use the same names as the [README get-started list](../README.md#get-started).

## 1 · Install Power

Get **UnoOne-Power-0.1.0-beta.3-windows-x64.zip** and **SHA256SUMS.txt** from the same Windows Beta 3 release. In the download folder open PowerShell and run

```powershell
Get-FileHash -Algorithm SHA256 .\UnoOne-Power-0.1.0-beta.3-windows-x64.zip
Get-Content .\SHA256SUMS.txt
```

Compare all 64 characters for the ZIP, ignoring letter case. Discard a mismatch. A match confirms that the ZIP matches the published file. It does not verify the publisher. Follow your organization’s software policy and keep device protections enabled.

Choose **Extract All** and run **UnoOne-Power.exe** from the extracted directory. Create a local vault, choose a strong passphrase and store it securely. The application uses your Windows profile. You do not need a cloud key for local chat.

## 2 · Choose your own local model or use the guided setup

Choose **Set up a local model** or **Model → Local models**. Before the first model starts, Power can show **Running in limited mode**. You can still install a local model or set up a provider. Power measures total and available memory and free space on the installation volume. The recommendation favors 12B when it fits comfortably and E4B on a smaller or busier machine. The device check runs locally. The final load also checks current resources and model metadata.

If you already have a compatible GGUF, skip the guided download and follow [Already have a GGUF or working offline?](#already-have-a-gguf-or-working-offline).

| Choose | Memory floor | Download with vision file | Best first use |
| --- | ---: | ---: | --- |
| [Gemma 4 E4B](https://huggingface.co/google/gemma-4-E4B-it) | 8 GiB | 5.97 GB | Short questions and everyday writing |
| [Gemma 4 12B](https://huggingface.co/google/gemma-4-12B-it) | 16 GiB | 7.84 GB | Larger local model on a roomier PC |
| Both | 16 GiB | 13.81 GB | Keep both installed and switch between them |

Leave at least 1 GiB free beyond the requested files. These figures are screening thresholds. Close memory-intensive programs if loading fails. Select **Check this PC again** to update the recommendation. Without enough memory you can still use a smaller compatible GGUF or your own provider.

1. Check one or both models and review the download size. Review the upstream model cards and license information before downloading.
2. Choose the SmartDeploy **Install … and load** button. Power checks the llama.cpp archive next to the app or fetches it from GitHub (25.74 MB). It retrieves the model and projector from Hugging Face and verifies their exact lengths and SHA-256 digests before registering the pair.
3. Keep Power open and in the foreground during setup. An unattended or explicit lock interrupts transfer. Use **Cancel setup** to stop. To resume after a lost connection or vault lock, select the same model again. Power rechecks the saved partial file. Cancelling discards the unfinished transfer. Previously completed models remain available.
4. Check which model actually started. To switch, choose the other installed model and select **Switch model**. An installed file alone does not indicate readiness.

<details><summary>Exact download sources and SHA-256</summary>

| File | SHA-256 |
| --- | --- |
| [gemma-4-E4B-it-Q4_K_M.gguf](https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/gemma-4-E4B-it-Q4_K_M.gguf) | `85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87` |
| [mmproj-BF16.gguf](https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/mmproj-BF16.gguf) | `ee01cba03fd9c71ea2ea722225d24a84f72e7197714367e550ef705ef8851bc6` |
| [gemma-4-12B-it-Q4_K_M.gguf](https://huggingface.co/bartowski/gemma-4-12B-it-GGUF/resolve/616ec4c40ea22ac4430d1bc456752bf99d87f41a/gemma-4-12B-it-Q4_K_M.gguf) | `d333b368be6cd655563fce18aede26027e208fdb13816d35eb06983ce054044b` |
| [mmproj-gemma-4-12B-it-BF16.gguf](https://huggingface.co/ggml-org/gemma-4-12B-it-GGUF/resolve/a29b2a6b584a5bdcb672ccdcda99ea9faeacc51a/mmproj-gemma-4-12B-it-BF16.gguf) | `9b1edfa05b634728ca4bfd60b4e6b278e95166c078fa54ae4fa83e680112fd1d` |

These fixed downloads use the user-model path. They do not activate the separate publisher-managed chat and private search bundle.

</details>

## 3 · Load and use the model

Choose **Load Model** if the guided setup did not already start the model. With **Local** selected, open Chat and ask *What is 17 plus 25? Give only the two digits.* Check the reply against **42**. Try a disposable note next. To continue a specific thread after a restart, select it under **Past chats**. Power can restore recent context for display while saving a new request as a separate thread. Local inference can run offline after setup.

For an optional provider, choose **Use my own API key** or **Model → Providers & routing**. Select a provider, use the native key prompt, refresh the list and choose a model. Review the route, permissions and spending settings before saving. Provider calls can send information off-device and incur charges. Keep API keys out of chat and bug reports. See [Privacy and network](PRIVACY.md).

## 4 · Return to your work

**Unlock with Windows.** Opt in at password sign-in with **Unlock with Windows on future launches**, or after saving your recovery words. In an existing unlocked vault, open **Settings → Security → Unlock with Windows**, confirm your current password in the app and choose **Enable one-click open**. Anyone using that signed-in Windows account can open the vault. Keep your password and recovery words safe. Manual lock and Windows lock still require an explicit unlock.

**Start a model after unlock.** Select the startup option while installing, or choose **Load and use at startup** for an available user model. Power stores the preference only after the requested model has started. A fallback cannot replace your chosen preference. Turn it off in Model Manager. Each vault has its own preferences. If a model is both linked and installed, you may see two entries with the same file name. Check the **Running** label and use **Check Health** to see which file is serving chat.

### Find a saved conversation

Open **Memory → Conversations** with the same vault unlocked. Saved exchanges appear newest first with local times. Try the exact words `17 plus 25` or the reply `42`. The search reads both sides of saved exchanges in the vault on this computer. It works without a loaded model, cloud key or embedding service.

* Choose **Open chat** to continue the original thread. Use **Past chats** for a list grouped by thread. Earlier records without a current thread identifier can still be read in Memory.
* Use **Older exchanges** to browse beyond the first 25. Search looks beyond the visible page. Choose **Refresh** to return to the newest matching page.
* Use **Vault search** to find other indexed text, including skills and activity. The previous mixed list could show internal records before recent conversations.
* The date uses Windows local time. **Today** refers to this computer's current calendar day. Hover over the time to see the full date.

### Does Power keep every message?

Ordinary completed chat turns are saved as question and answer pairs in your encrypted vault. Some failure messages can also be saved. Cancelled requests, temporary context such as excerpts from shared tabs, some provider refusals and certain read-only lookups are excluded. Check the save warning if Power locks or loses access. Deleted turns stay deleted. This update reads existing records and cannot reconstruct a turn that was never saved.

**History and model recall are different.** Seeing a message in Memory means a record is available in this vault. Only selected context fits in a model request. A model may need you to reopen the relevant thread or quote the earlier detail. Follow the routing controls before sharing information with a provider.

## Already have a GGUF or working offline?

If you have a compatible chat GGUF, keep it in a stable folder. Otherwise, see the [Gemma 4 E2B Q4_K_M file on Hugging Face](https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/blob/main/gemma-4-E2B-it-Q4_K_M.gguf). Read the model terms. Download the **3.11 GB** file only if they suit your use. A projector, embedding model or adapter alone cannot answer chat questions.

The SHA-256 of the file used for testing is

```text
740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8
```

Check yours with `Get-FileHash -Algorithm SHA256 .\gemma-4-E2B-it-Q4_K_M.gguf`. If it differs, confirm the upstream version and checksum before using it.

Open **Model → Local models** in the unlocked local vault. Expand **Already have a GGUF? Install or verify the CPU runtime separately** and select **Install or verify CPU runtime**. Power looks next to the EXE for `llama-b13171-bin-win-cpu-x64.zip`. If absent, setup downloads that archive from GitHub over HTTPS. It checks the expected byte count and SHA-256 before extracting the required files. Keep the vault open until it confirms installation.

For an offline PC, transfer the [original runtime ZIP](https://github.com/ggml-org/llama.cpp/releases/download/b13171/llama-b13171-bin-win-cpu-x64.zip) and the model from a trusted connected machine. Keep the runtime ZIP intact beside the EXE and click the same button. Neither file needs to be uploaded to InBharat.

<details><summary>Runtime checksum and recovery</summary>

```text
5d91f747a77f5418ba825ec7f6b7a51c31fdbada720a51ad6ba3c3982525fbef
```

On a checksum error, discard the damaged download and retry. On a conflict with a previous CPU runtime, close Power, preserve your data and ask for help with the exact error. The installer refuses to replace a different runtime. Never delete the vault to repair an installation.

</details>

Open **Available Models → Add a local model**. Enter the complete path to your chat GGUF or its folder without quotes. On a local Windows installation, **Copy models and vision files into Power’s private storage** starts checked. Choose **Add model**, wait for verification, confirm the selected model and choose **Load Model**.

* **Copy** imports the selected GGUF or the models in the selected folder and discovered vision files. Choose a single model if you want to limit disk use. The original files stay in place. Power checks the saved bytes and registers the copy. The two exact catalog pairs use their normal SmartDeploy locations. Keep at least 1 GiB free beyond the copy.
* **Link** by unchecking Copy. The original files must stay available at their registered paths. A vision file must be a discovered candidate beside the model. With several candidates, explicitly choose the right projector or use text-only.
* The private model folder is inside this Windows installation. The GGUF files are separate from encrypted vault records. Protect the files and keep a source copy independently of your vault backup.

## Back up and restore the vault

Lock the vault, then choose **Create encrypted backup**. Use **Back up and test password** if you need a sealed copy that can be restored on a new installation. Copy the backup folder off this disk if you need protection against disk loss. Restore is available only on a new installation with no vault yet. Full steps: [Vault backup and restore](VAULT_BACKUP.md).

## If something goes wrong

| Symptom | Check |
| --- | --- |
| No window | Check that you extracted the full ZIP and that WebView2 is available. If Windows blocked Power, keep protections enabled and [get help](https://github.com/inbharatai/UnoOne-Power/issues/new/choose). |
| Installer cannot download | Check connectivity or use the offline ZIP. Verify the file name and checksum. |
| No model appears | Select the actual chat GGUF and refresh. Keep the file in place. |
| A projector is rejected | Use the matching vision file beside the model. Re-add a moved pair from its new folder. For text chat only, choose **Text-only / no projector**. Never rename an unrelated file to force a match. |
| Copy needs more space | Use one GGUF at a time, free space, or uncheck Copy to link the original pair. |
| Insufficient memory | Reduce context, close other programs, or use a smaller model. Respect device checks. |
| No cloud response | Check the active route, provider, model ID and any provider spending limits. Keep your key private. |
| Model or tool marked unavailable | Check [what the beta includes](STATUS.md). A managed, training, speech or search runtime may require additional assets. |
| Need a vault backup or restore | Follow [Vault backup and restore](VAULT_BACKUP.md). Do not delete the vault to repair an installation. |

Closing the main window while the vault is unlocked sends Power to the Windows tray. To exit completely, open Power, choose **Lock**, then close the locked window. When updating, exit Power completely, extract the new version into a separate folder and retain your previous installation and a protected backup. Removing the executable folder leaves profile data on the PC.
