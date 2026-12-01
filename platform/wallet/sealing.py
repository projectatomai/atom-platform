"""Encrypt the wallet so only one ATOM device's key can open it.

PROTOTYPE CONSTRUCTION, stdlib only: HMAC-SHA512 key derivation, HMAC-SHA256
keystream, encrypt-then-MAC. It shows the contract (wrong key or tampering
fails loudly). Production replaces it with the secure element's audited AEAD
(AES-256-GCM or XChaCha20-Poly1305) and encrypts to the receiving device's
hardware public key.
"""

from __future__ import annotations

import hashlib
import hmac
import secrets

_MAGIC = b"ATOMSEAL1"


class SealError(ValueError):
    pass


def _keys(device_key: bytes, salt: bytes) -> tuple[bytes, bytes]:
    okm = hmac.new(salt, b"atom-seal-key\x00" + device_key, hashlib.sha512).digest()
    return okm[:32], okm[32:]


def _stream(key: bytes, nonce: bytes, length: int) -> bytes:
    out = bytearray()
    counter = 0
    while len(out) < length:
        out += hmac.new(key, nonce + counter.to_bytes(8, "big"), hashlib.sha256).digest()
        counter += 1
    return bytes(out[:length])


def seal_to_device(device_key: bytes, data: bytes) -> bytes:
    salt, nonce = secrets.token_bytes(16), secrets.token_bytes(16)
    enc, mac = _keys(device_key, salt)
    ct = bytes(a ^ b for a, b in zip(data, _stream(enc, nonce, len(data))))
    head = _MAGIC + salt + nonce
    return head + ct + hmac.new(mac, head + ct, hashlib.sha256).digest()


def open_on_device(device_key: bytes, blob: bytes) -> bytes:
    if len(blob) < 9 + 32 + 32 or not blob.startswith(_MAGIC):
        raise SealError("Not a sealed ATOM wallet")
    salt, nonce = blob[9:25], blob[25:41]
    ct, tag = blob[41:-32], blob[-32:]
    enc, mac = _keys(device_key, salt)
    if not hmac.compare_digest(tag, hmac.new(mac, blob[:41] + ct, hashlib.sha256).digest()):
        raise SealError("Wrong device key, or the sealed wallet was changed")
    return bytes(a ^ b for a, b in zip(ct, _stream(enc, nonce, len(ct))))
