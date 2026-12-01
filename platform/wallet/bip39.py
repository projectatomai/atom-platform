"""Standard BIP-39 recovery phrase: 12 words, readable by any Bitcoin wallet app.

12 words = 128 bits of entropy + 4-bit checksum, the shortest standard phrase.
The same words restore the wallet in Sparrow, Electrum, BlueWallet, hardware
wallets and every ATOM device, so the person never depends on us.
"""

from __future__ import annotations

import hashlib
from pathlib import Path
import secrets
import unicodedata

WORDS = Path(__file__).with_name("bip39_english.txt").read_text().split()
_INDEX = {w: i for i, w in enumerate(WORDS)}
assert len(WORDS) == 2048


def new_phrase() -> str:
    return phrase_from_entropy(secrets.token_bytes(16))


def phrase_from_entropy(entropy: bytes) -> str:
    if len(entropy) != 16:
        raise ValueError("ATOM wallets use 128-bit entropy (12 words)")
    checksum = hashlib.sha256(entropy).digest()[0] >> 4
    bits = (int.from_bytes(entropy, "big") << 4) | checksum
    return " ".join(WORDS[(bits >> (11 * (11 - i))) & 0x7FF] for i in range(12))


def normalize(phrase: str) -> str:
    return " ".join(unicodedata.normalize("NFKD", phrase).lower().split())


def entropy_from_phrase(phrase: str) -> bytes:
    words = normalize(phrase).split()
    if len(words) != 12:
        raise ValueError(f"A recovery phrase has 12 words; this has {len(words)}")
    unknown = [w for w in words if w not in _INDEX]
    if unknown:
        raise ValueError(f"Not a recovery word: {unknown[0]}")
    bits = 0
    for w in words:
        bits = (bits << 11) | _INDEX[w]
    entropy = (bits >> 4).to_bytes(16, "big")
    if hashlib.sha256(entropy).digest()[0] >> 4 != bits & 0xF:
        raise ValueError("These words don't fit together; check for a typo or a swapped word")
    return entropy


def is_valid(phrase: str) -> bool:
    try:
        entropy_from_phrase(phrase)
        return True
    except ValueError:
        return False


def seed_from_phrase(phrase: str, passphrase: str = "") -> bytes:
    """BIP-39 seed (PBKDF2-HMAC-SHA512, 2048 rounds) that BIP-32/84 keys derive from."""
    entropy_from_phrase(phrase)
    salt = "mnemonic" + unicodedata.normalize("NFKD", passphrase)
    return hashlib.pbkdf2_hmac("sha512", normalize(phrase).encode(), salt.encode(), 2048)
