# Building a release

Nothing here has been run yet; it is the plan for Phase 9's installer.

## Release build

```
cargo build --release -p ferrodisk-gui -p ferrodisk-cli -p ferrodisk-preos --features ferrodisk-core/physical-writes
```

Only a release build with `physical-writes` can write to a real disk, and only after the user types the disk's model name. CI builds debug executables, which can't write to a real disk.

## Installer (MSI)

The plan is [cargo-wix](https://github.com/volks73/cargo-wix) with the WiX Toolset v3:

1. `cargo install cargo-wix` and install WiX v3 on the build machine.
2. `cargo wix init -p ferrodisk-gui` creates `crates/gui/wix/main.wxs`. Add `ferrodisk.exe` and `ferrodisk-agent.exe` as components, and a Start menu shortcut.
3. `cargo wix -p ferrodisk-gui --nocapture` builds `target/wix/ferrodisk-*.msi`.
4. Install and uninstall on clean Windows 10 and 11 VMs. Check that nothing is left in `%ProgramData%\Ferrodisk` except the journal folder, and that an uninstall keeps an unfinished journal.

## Code signing

- Sign `ferrodisk.exe`, `ferrodisk-gui.exe`, `ferrodisk-agent.exe` and the MSI with an Authenticode certificate (an EV certificate avoids SmartScreen warnings on new releases), using `signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256`.
- Keep the private key in a hardware token or a cloud HSM, never in the repository or CI secrets in plain form.
- WinPE runs only signed drivers but any user-mode program, so the agent doesn't need extra signing for WinPE. Secure Boot only applies to the boot loader, which comes from the ADK.

## Decisions for you

- The product licence (the repository has none yet).
- The certificate and who holds it.
- Whether the installer should register the PreOS boot entry, or only Ferrodisk when the user queues a PreOS job (recommended).
