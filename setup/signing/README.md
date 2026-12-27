# Files for Windows without test mode

`setup/signing.py` uses these files when it makes a VM. The [design notes](../../docs/design.md#windows-without-test-mode-2026-12-28)
explain how it works.

| File | What it is |
| --- | --- |
| `policy.xml` | Which drivers Windows loads: those that Microsoft signed, and those that the VM's own key signed |
| `policy.bin` | The same for Windows, made from `policy.xml`. Its two placeholders are replaced by the hashes of each VM's own certificates |
| `kek-2011.der`, `kek-2023.der` | Microsoft's keys that may update Secure Boot's lists |
| `windows-2011.der`, `windows-2023.der` | Microsoft's certificates for starting Windows |
| `dbx.efiauth2` | Microsoft's list of programs that Secure Boot must refuse |

The last five are from Microsoft's
[secureboot_objects](https://github.com/microsoft/secureboot_objects/tree/v1.7.2), version 1.7.2, unchanged, under
[this licence](../licenses/Secure-Boot-objects.txt): `PreSignedObjects/KEK/Certificates`, `PreSignedObjects/DB/Certificates`
and `PostSignedObjects/SignedByKEK2023/dbx_x64.efiauth2`.

**No private key belongs here.** Each VM's keys are made on your computer, in the VM's folder.

## Make policy.bin again

Only Windows can translate the policy. After a change to `policy.xml`, run this in PowerShell as
administrator in any Windows 11 Pro, and commit both files:

```powershell
ConvertFrom-CIPolicy policy.xml policy.bin
(Get-FileHash policy.bin).Hash    # 54AFAC1C348C18959C656C9EADAD2E142CFAB6859B6E61D9CD129FFE572A557E
```

The hash is that of the file here. Windows 11 build 26200.8328 gave the same file each time.
