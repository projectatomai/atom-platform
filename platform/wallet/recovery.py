"""Wallet keeping, first-time backup and guided recovery on ATOM devices.

Local prototype: no network, no real coins. The rule it enforces: a person can
lose any device, or every device, and still get their wallet back, while we
never hold anything that can move their coins.

Two layers:
1. The 12-word recovery phrase (standard BIP-39). Shown once at setup, written
   down or photographed, confirmed by re-entering words. It alone restores the
   wallet on any ATOM device or any other Bitcoin wallet app.
2. Device copies. Every ATOM device the person adds (Communicator, Desktop,
   Watch) keeps the wallet in its secure element. A new device gets the wallet
   only with approval on a device that already has it, so losing one device
   never even needs the phrase.
"""

from __future__ import annotations

from dataclasses import dataclass, field
import hashlib
import secrets

import bip39
from sealing import open_on_device, seal_to_device

DEVICE_KINDS = ("communicator", "desktop", "watch")
CONFIRM_WORDS = 3

PHOTO_WARNING = (
    "A photo works, but phone photos often copy themselves to cloud photo "
    "libraries. Keep the photo out of cloud sync, or write the words on paper instead."
)
WRITE_DOWN_TEXT = (
    "These 12 words are your Bitcoin wallet. Anyone with them can spend it, and "
    "they bring it back if you lose every device. Write them down in order or take "
    "a photo, keep them somewhere safe, and never type them into a website or share them."
)


def wallet_id(phrase: str) -> str:
    """Public fingerprint so a restore can show it rebuilt the same wallet."""
    return hashlib.sha256(b"atom-wallet-id\x00" + bip39.entropy_from_phrase(phrase)).hexdigest()[:16]


@dataclass
class Device:
    device_id: str
    kind: str
    device_key: bytes = field(repr=False)
    sealed_phrase: bytes | None = field(default=None, repr=False)
    lost: bool = False

    @staticmethod
    def new(device_id: str, kind: str) -> "Device":
        if kind not in DEVICE_KINDS:
            raise ValueError(f"Unknown ATOM device kind {kind!r}")
        return Device(device_id, kind, secrets.token_bytes(32))

    def has_wallet(self) -> bool:
        return self.sealed_phrase is not None and not self.lost

    def store(self, phrase: str) -> None:
        self.sealed_phrase = seal_to_device(self.device_key, bip39.normalize(phrase).encode())

    def unlock(self) -> str:
        """Stand-in for a biometric-gated secure-element read."""
        if not self.has_wallet():
            raise PermissionError("This device does not hold the wallet")
        return open_on_device(self.device_key, self.sealed_phrase).decode()


class FirstSetup:
    """Device setup: show the phrase, ask them to save it, check a few words, done."""

    def __init__(self, device: Device):
        self.device = device
        self._phrase = bip39.new_phrase()
        self.step = "show_phrase"
        self.positions: list[int] = []

    def show_phrase(self) -> dict:
        if self.step != "show_phrase":
            raise PermissionError("The phrase is shown once during setup")
        self.step = "saved?"
        return {"words": self._phrase.split(), "explain": WRITE_DOWN_TEXT, "photo_note": PHOTO_WARNING}

    def i_saved_it(self) -> list[int]:
        """Ask for three random words (1-based positions) to prove the backup."""
        if self.step != "saved?":
            raise PermissionError("Show the phrase first")
        self.positions = sorted(secrets.SystemRandom().sample(range(1, 13), CONFIRM_WORDS))
        self.step = "confirm"
        return self.positions

    def confirm(self, answers: dict[int, str]) -> bool:
        if self.step != "confirm":
            raise PermissionError("Not waiting for confirmation")
        words = self._phrase.split()
        if all(bip39.normalize(answers.get(p, "")) == words[p - 1] for p in self.positions):
            self.device.store(self._phrase)
            self.step = "done"
            self._phrase = ""
            return True
        self.step = "show_phrase"  # wrong: show the words again and retry
        return False

    def back_to_words(self) -> None:
        self.step = "show_phrase"


class Wallet:
    def __init__(self, setup: FirstSetup):
        if setup.step != "done":
            raise PermissionError("Finish the backup check before the wallet opens")
        self.wallet_id = wallet_id(setup.device.unlock())
        self.devices: dict[str, Device] = {setup.device.device_id: setup.device}

    def add_device(self, new: Device, approving_device_id: str) -> None:
        approver = self.devices.get(approving_device_id)
        if approver is None or not approver.has_wallet():
            raise PermissionError("Approve on an ATOM device that already holds this wallet")
        new.store(approver.unlock())
        self.devices[new.device_id] = new

    def report_lost(self, device_id: str) -> None:
        self.devices[device_id].lost = True

    def live_devices(self) -> list[Device]:
        return [d for d in self.devices.values() if d.has_wallet()]

    def show_phrase_again(self, device_id: str) -> list[str]:
        """Settings > Wallet > Show recovery phrase, behind a fresh biometric check."""
        return self.devices[device_id].unlock().split()

    def tips(self) -> list[str]:
        if len(self.live_devices()) < 2:
            return ["Add another ATOM device; then losing one device never needs your 12 words."]
        return []


class GuidedRecovery:
    """"Get my wallet back" on a new ATOM device.

    Path A: a device that still has the wallet approves. Nothing to type.
    Path B: no devices left: type the 12 words.
    """

    def __init__(self, new_device: Device):
        self.device = new_device

    def from_surviving_device(self, wallet: Wallet, device_id: str) -> str:
        wallet.add_device(self.device, device_id)
        return wallet.wallet_id

    def from_phrase(self, phrase: str) -> str:
        bip39.entropy_from_phrase(phrase)  # raises with a plain-language reason
        self.device.store(phrase)
        return wallet_id(phrase)
