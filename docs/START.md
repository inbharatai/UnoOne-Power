# Your first local answer

[Download Windows x64](https://github.com/inbharatai/UnoOne-Power/releases/tag/v0.1.0-beta.1) · [Known limits](STATUS.md) · [Get help](https://github.com/inbharatai/UnoOne-Power/issues/new/choose)

Use a current Windows x64 PC with [Microsoft Edge WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/). Free memory and disk requirements vary with your chosen model. Start with a small model, close memory-intensive applications and use a local folder that you control.

## 1 · Verify and open the beta

Get **UnoOne-Power-0.1.0-beta.1-windows-x64.zip** and **SHA256SUMS.txt** from the same release. In the download folder open PowerShell and run

```powershell
Get-FileHash -Algorithm SHA256 .\UnoOne-Power-0.1.0-beta.1-windows-x64.zip
Get-Content .\SHA256SUMS.txt
```

Compare all 64 characters for the ZIP, ignoring letter case. Discard a mismatch. A checksum checks the file against the published digest. This preview has no Windows publisher signature. Windows may show a warning. Follow your organization’s software policy and keep device protections enabled.

Choose **Extract All** and run **UnoOne-Power.exe** from the extracted directory. Create a local vault, choose a strong passphrase and store it securely. The application uses your Windows profile. You do not need a cloud key for local chat.

## 2 · Get a text model

If you have a compatible chat GGUF, keep it in a stable folder. Otherwise, see the [Gemma 4 E2B Q4_K_M file on Hugging Face](https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/blob/main/gemma-4-E2B-it-Q4_K_M.gguf). Read the model terms. Download the **3.11 GB** file only if they suit your use. A projector, embedding model or adapter alone cannot answer chat questions.

The SHA-256 of the file used for testing is

```text
740185b21d22ceb83a11c3aa62ad5842ef32c70f6096d756bbee85a1e4ec34b8
```

Check yours with `Get-FileHash -Algorithm SHA256 .\gemma-4-E2B-it-Q4_K_M.gguf`. If it differs, confirm the upstream version and checksum before using it.

## 3 · Set up the CPU runtime

Open **Model Manager → Local models** in the unlocked local vault. Select **Install or verify CPU runtime**. Power looks next to the EXE for `llama-b13171-bin-win-cpu-x64.zip`. If absent, setup downloads that archive from GitHub over HTTPS. It checks the expected byte count and SHA-256 before extracting the required files. Keep the vault open until it confirms installation.

For an offline PC, transfer the [original runtime ZIP](https://github.com/ggml-org/llama.cpp/releases/download/b13171/llama-b13171-bin-win-cpu-x64.zip) and the model from a trusted connected machine. Keep the runtime ZIP intact beside the EXE and click the same button. Neither file needs to be uploaded to InBharat.

<details><summary>Runtime checksum and recovery</summary>

```text
5d91f747a77f5418ba825ec7f6b7a51c31fdbada720a51ad6ba3c3982525fbef
```

On a checksum error, discard the damaged download and retry. On a conflict with a previous CPU runtime, close Power, preserve your data and ask for help with the exact error. The installer refuses to replace a different runtime. Never delete the vault to repair an installation.

</details>

## 4 · Register, load and ask

1. Under **Available Models → Add a local model**, enter the complete path to the GGUF in **Local model path** without surrounding quotes. Choose the add action. Power remembers the location, so moving the file breaks the reference.
2. Select the chat model. Choose CPU for this package. Use **Load Model**. Allow time for verification and the first load. If an optional managed download asks for publisher approval, use the file path workflow above.
3. Start a chat with **Local** selected. Try *What is 17 plus 25? Give only the two digits.* Check the response and the routing indicator. For a practical second test, ask Power to explain a paragraph of non-sensitive text.
4. To test offline operation, disconnect only after installation and loading. Start a new chat and ask a different question.

## If something goes wrong

| Symptom | Check |
| --- | --- |
| No window | Confirm the full ZIP was extracted, WebView2 is available and your system allows unsigned programs. |
| Installer cannot download | Check connectivity or use the offline ZIP. Verify the file name and checksum. |
| No model appears | Select the actual chat GGUF and refresh. Keep the file in place. |
| Insufficient memory | Reduce context, close other programs, or use a smaller model. Respect device checks. |
| No cloud response | Check the active route, provider, model ID and any provider spending limits. Keep your key private. |
| Model or tool marked unavailable | Check [what the beta includes](STATUS.md). A managed, training, speech or search runtime may require additional assets. |

When updating, exit Power completely, extract the new version into a separate folder and retain your previous installation and a protected backup. Removing the executable folder leaves profile data on the PC.
