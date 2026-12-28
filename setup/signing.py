"""The keys of a VM, and what they sign. Windows' "custom kernel signers" load drivers that
Microsoft didn't sign, without test mode, if a policy names their certificate and the policy is
signed with a key from the VM's own firmware. setup/selene loads this file and hands itself over.
signing/README.md says where the files in signing/ come from."""
import base64, datetime, hashlib, os, re, secrets, struct, subprocess, uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent / "signing"
POLICY_ID = "{5E1E4E00-5167-4ED0-9C4B-0D21B2C0A001}"
# What stands in policy.bin for the hashes of this VM's two certificates.
POLICY_SIGNER, DRIVER_SIGNER = b"\x51" * 32, b"\xd1" * 32
NAMES = {"pk": "Selene VM Platform Key", "kek": "Selene VM Key Exchange Key", "driver": "Selene VM Driver Signer"}

# UEFI identifiers
MICROSOFT = uuid.UUID("77fa9abd-0359-4d32-bd60-28f4e78f784b")
GLOBAL = uuid.UUID("8be4df61-93ca-11d2-aa0d-00e098032b8c")
SECURITY_DATABASE = uuid.UUID("d719b2cb-3d3a-4596-a3bc-dad00e67656f")
SECURE_BOOT_ENABLE = uuid.UUID("f0a30bc7-af08-4556-99c4-001009c93a44")
CUSTOM_MODE = uuid.UUID("c076ec0c-7028-4399-a072-71ee5c448b9f")
X509 = uuid.UUID("a5c059a1-94e4-4aa7-87b5-ab155c2bf072")
PKCS7 = uuid.UUID("4aafd29d-68df-49ee-8aa9-347d375665a7")
NVDATA_VOLUME = uuid.UUID("fff12b8d-7696-4c8b-a985-2747075b4f50")
AUTH_VARIABLES = uuid.UUID("aaf32c78-947b-439a-a180-2e144ec37792")


def openssl(selene, *arguments, data=None):
    done = subprocess.run(["openssl", *map(str, arguments)], input=data, capture_output=True)
    if done.returncode:
        raise selene.Problem(f"openssl {arguments[0]} failed: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


# --- Keys ----------------------------------------------------------------------

def keys(machine):
    return machine.path("keys")


def certificate(machine, name):
    """The certificate in DER."""
    text = (keys(machine) / f"{name}.crt").read_text()
    return base64.b64decode(re.search(r"BEGIN CERTIFICATE-----(.*?)-----END", text, re.DOTALL)[1])


def fingerprint(machine):
    """What tells this VM's driver certificate from that of another VM."""
    return hashlib.sha256(certificate(machine, "driver")).hexdigest()


def damaged(selene, machine, name):
    """Whether a key and its certificate can't be read or don't belong together."""
    try:
        return openssl(selene, "pkey", "-in", keys(machine) / f"{name}.key", "-pubout") != openssl(selene, "x509", "-in", keys(machine) / f"{name}.crt", "-noout", "-pubkey")
    except selene.Problem:
        return True


def make_keys(selene, machine):
    """The firmware's two keys and the one for drivers, unless the VM has them. The first two
    never leave this folder. The driver's stays the same, because the policy names it.
    Only for a VM that Windows isn't installed in yet: it replaces keys that are damaged."""
    folder = keys(machine)
    folder.mkdir(mode=0o700, exist_ok=True)
    folder.chmod(0o700)
    settings = folder / "openssl.cnf"               # openssl 1.1.1 and LibreSSL need one with this section
    settings.write_text("[req]\ndistinguished_name = name\n[name]\n")
    ca = ("basicConstraints=critical,CA:TRUE", "keyUsage=critical,digitalSignature,keyCertSign,cRLSign")
    code = ("basicConstraints=critical,CA:FALSE", "keyUsage=critical,digitalSignature", "extendedKeyUsage=codeSigning")
    for name, title in NAMES.items():
        key, crt = folder / f"{name}.key", folder / f"{name}.crt"
        if key.is_file() and crt.is_file() and not damaged(selene, machine, name):
            key.chmod(0o600)
            continue
        dates = ["-days", "7300"]
        if b"-not_before" in subprocess.run(["openssl", "req", "-help"], capture_output=True).stderr:
            # Windows reads the VM's clock as local time, so it can be hours behind.
            now = datetime.datetime.now(datetime.timezone.utc)
            dates = [part for option, days in (("-not_before", -2), ("-not_after", 7300))
                     for part in (option, f"{now + datetime.timedelta(days=days):%Y%m%d%H%M%SZ}")]
        extensions = [part for extension in (code if name == "driver" else ca) for part in ("-addext", extension)]
        openssl(selene, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-config", settings, "-subj", f"/CN={title}",
                "-set_serial", f"0x{secrets.randbits(126) | 1 << 126:x}", *dates, *extensions, "-keyout", f"{key}.new", "-out", crt)
        os.chmod(f"{key}.new", 0o600)
        os.replace(f"{key}.new", key)       # last, so that an interrupted run makes both again
    settings.unlink()


def driver_key(selene, machine, target):
    """Write the driver's key for Windows, locked with a password that is used once. Returns that."""
    for name in ("driver.key", "driver.crt"):
        if not (keys(machine) / name).is_file():
            raise selene.Problem(f"{keys(machine) / name} is missing. Windows only loads drivers signed with this VM's own key, so put "
                                 "the folder \"keys\" back from your backup.")
    if damaged(selene, machine, "driver") or machine.config.get("driver_certificate", fingerprint(machine)) != fingerprint(machine):
        raise selene.Problem(f"The driver key in {keys(machine)} is damaged or belongs to another VM. Windows only loads drivers signed with this "
                             "VM's own key, so put the folder \"keys\" back from your backup.")
    password = secrets.token_hex(24)
    openssl(selene, "pkcs12", "-export", "-inkey", keys(machine) / "driver.key", "-in", keys(machine) / "driver.crt",
            "-passout", "stdin", "-out", target, data=password.encode() + b"\n")
    return password


# --- The policy ----------------------------------------------------------------

def element(data, start=0):
    """Where the value of the DER element at start begins and ends."""
    length, begin = data[start + 1], start + 2
    if length & 0x80:
        begin += length & 0x7F
        length = int.from_bytes(data[start + 2:begin], "big")
    return begin, begin + length


def der(tag, *parts):
    body = b"".join(parts)
    if len(body) < 128:
        return bytes([tag, len(body)]) + body
    length = len(body).to_bytes((len(body).bit_length() + 7) // 8, "big")
    return bytes([tag, 0x80 | len(length)]) + length + body


def signed_part(cert):
    """The part of a certificate that its issuer signed. Policies name certificates by its hash."""
    begin, _ = element(cert)
    return cert[begin:element(cert, begin)[1]]


def issuer_and_serial(cert):
    fields, position = [], element(signed_part(cert))[0]
    part = signed_part(cert)
    while position < len(part) and len(fields) < 4:         # version, serial number, algorithm, issuer
        end = element(part, position)[1]
        fields.append(part[position:end])
        position = end
    return der(0x30, fields[3], fields[1])


def sign_policy(selene, content, key, cert):
    """A policy as Windows reads it: PKCS #7 with the content type for policies. Built here,
    because openssl's own command gives it another version number."""
    def oid(text):
        return bytes.fromhex(text)
    sha256 = der(0x30, oid("0609608648016503040201"))
    kind = oid("06092b0601040182374f01")               # 1.3.6.1.4.1.311.79.1
    attributes = der(0x30, oid("06092a864886f70d010903"), der(0x31, kind)) \
        + der(0x30, oid("06092a864886f70d010904"), der(0x31, der(4, hashlib.sha256(content).digest())))
    signature = openssl(selene, "dgst", "-sha256", "-sign", key, data=der(0x31, attributes))
    signer = der(0x30, b"\2\1\1", issuer_and_serial(cert), sha256, der(0xA0, attributes),
                 der(0x30, oid("06092a864886f70d010101"), b"\5\0"), der(4, signature))
    signed = der(0x30, b"\2\1\1", der(0x31, sha256), der(0x30, kind, der(0xA0, der(4, content))), der(0xA0, cert), der(0x31, signer))
    return der(0x30, oid("06092a864886f70d010702"), der(0xA0, signed))


def write_policy(selene, machine, target):
    """This VM's policy: the prepared one with the hashes of this VM's certificates."""
    policy = (HERE / "policy.bin").read_bytes()
    for mark, name in ((POLICY_SIGNER, "kek"), (DRIVER_SIGNER, "driver")):
        assert policy.count(mark) == 1
        policy = policy.replace(mark, hashlib.sha256(signed_part(certificate(machine, name))).digest())
    target.write_bytes(sign_policy(selene, policy, keys(machine) / "kek.key", certificate(machine, "kek")))


# --- The firmware's variables ---------------------------------------------------

def certificate_list(owner, cert):
    """An EFI_SIGNATURE_LIST with one certificate."""
    return X509.bytes_le + struct.pack("<LLL", 28 + 16 + len(cert), 0, 16 + len(cert)) + owner.bytes_le + cert


def variable(name, vendor, data, when=None):
    """One record of edk2's variable store. Those with a time only change with a signature."""
    attributes, stamp = (0x27, struct.pack("<HBBBBBxLhBx", *when, 0, 0, 0)) if when else (0x03, bytes(16))
    title = (name + "\0").encode("utf-16-le")
    record = struct.pack("<HBxLQ", 0x55AA, 0x3F, attributes, 0) + stamp + struct.pack("<LLL", 0, len(title), len(data)) + vendor.bytes_le + title + data
    return record + b"\xff" * (-len(record) % 4)


def write_variables(selene, machine, template, target):
    """Turn Secure Boot on with this VM's keys and Microsoft's. template is the raw variable
    store that comes with the firmware. Variables that it has already are dropped."""
    store = Path(template).read_bytes()
    unknown = selene.Problem("The UEFI firmware on this computer keeps its settings in a way that Selene doesn't know.")
    if store[16:32] != NVDATA_VOLUME.bytes_le or store[40:44] != b"_FVH":
        raise unknown
    start = struct.unpack_from("<H", store, 48)[0]
    size, form, state = struct.unpack_from("<LBB", store, start + 16)
    if store[start:start + 16] != AUTH_VARIABLES.bytes_le or (form, state) != (0x5A, 0xFE):
        raise unknown
    owner, update = uuid.uuid4(), (HERE / "dbx.efiauth2").read_bytes()
    length, _, kind = struct.unpack_from("<LHH", update, 16)        # the lists follow a signature
    assert kind == 0x0EF1 and update[24:40] == PKCS7.bytes_le
    when = (2010, 1, 1, 0, 0, 0)            # old, so that Microsoft's later updates aren't refused

    def lists(ours, *names):
        return b"".join([certificate_list(owner, certificate(machine, name)) for name in ours]
                        + [certificate_list(MICROSOFT, (HERE / f"{name}.der").read_bytes()) for name in names])

    records = b"".join((
        variable("CustomMode", CUSTOM_MODE, b"\0"),
        variable("KEK", GLOBAL, lists(["kek"], "kek-2011", "kek-2023"), when),
        variable("PK", GLOBAL, lists(["pk"]), when),
        variable("SecureBootEnable", SECURE_BOOT_ENABLE, b"\1"),
        variable("db", SECURITY_DATABASE, lists([], "windows-2011", "windows-2023"), when),
        variable("dbx", SECURITY_DATABASE, update[16 + length:], (2010, 3, 6, 19, 17, 21))))
    first, end = start + 28, start + size
    if len(records) > end - first:
        raise unknown
    target.write_bytes(store[:first] + records + b"\xff" * (end - first - len(records)) + store[end:])
