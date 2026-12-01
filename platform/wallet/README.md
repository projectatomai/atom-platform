# Glimmer wallet keeping and recovery: local prototype

Runnable reference for the requirement in
[wallet recovery](../../docs/wallet-recovery-2026-12-01.md): a person never
loses their Bitcoin wallet, even if they lose every ATOM device, and we never
hold anything that can move their coins. Python 3.9+, no packages, no network,
no real coins.

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -v
```

- `bip39.py`: standard 12-word BIP-39 phrase (official English list in
  `bip39_english.txt`), checksum checks and seed derivation, tested against the
  official BIP-39 vectors, so the same words work in Sparrow and any other wallet.
- `recovery.py`: first setup (show the words once, ask the person to save them,
  check three random words), device copies across Communicator, Desktop and
  Watch with approval from a device that already holds the wallet, "show my
  words again" behind biometrics, and guided recovery from a surviving device
  or from the 12 words.
- `sealing.py`: prototype stand-in for secure-element encryption. Not for real
  keys; production uses the device's audited hardware AEAD.

The tests lose every combination of the three devices and prove the wallet
always comes back.
