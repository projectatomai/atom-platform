from itertools import combinations
import unittest

import bip39
from recovery import Device, FirstSetup, GuidedRecovery, Wallet, wallet_id
from sealing import SealError, open_on_device, seal_to_device


def finished_setup(kind="communicator"):
    setup = FirstSetup(Device.new("phone-1", kind))
    words = setup.show_phrase()["words"]
    positions = setup.i_saved_it()
    assert setup.confirm({p: words[p - 1] for p in positions})
    return setup, " ".join(words)


class Bip39Test(unittest.TestCase):
    def test_official_vectors(self):
        self.assertEqual(bip39.phrase_from_entropy(bytes(16)), " ".join(["abandon"] * 11 + ["about"]))
        self.assertEqual(
            bip39.seed_from_phrase(bip39.phrase_from_entropy(bytes(16)), "TREZOR").hex(),
            "c55257c360c07c72029aebc1b53c05ed0362ada38ead3e3e9efa3708e53495531f09a6987599d18264c1e1c92f2cf141630c7a3c4ab7c81b2f001698e7463b04")
        legal = "legal winner thank year wave sausage worth useful legal winner thank yellow"
        self.assertEqual(bip39.phrase_from_entropy(bytes([0x7F] * 16)), legal)
        self.assertEqual(
            bip39.seed_from_phrase(legal, "TREZOR").hex(),
            "2e8905819b8723fe2c1d161860e5ee1830318dbf49a83bd451cfb8440c28bd6fa457fe1296106559a3c80937a1c1069be3a3a5bd381ee6260e8d9739fce1f607")

    def test_new_phrase_is_12_valid_words_and_round_trips(self):
        for _ in range(50):
            p = bip39.new_phrase()
            self.assertEqual(len(p.split()), 12)
            self.assertEqual(bip39.phrase_from_entropy(bip39.entropy_from_phrase(p)), p)

    def test_typos_and_swaps_are_caught(self):
        p = bip39.phrase_from_entropy(bytes([0x7F] * 16))
        with self.assertRaisesRegex(ValueError, "Not a recovery word"):
            bip39.entropy_from_phrase(p.replace("sausage", "sausag"))
        w = p.split()
        w[0], w[4] = w[4], w[0]
        self.assertFalse(bip39.is_valid(" ".join(w)))
        self.assertTrue(bip39.is_valid("  " + p.upper() + " "))
        with self.assertRaisesRegex(ValueError, "12 words"):
            bip39.entropy_from_phrase("legal winner")


class SetupTest(unittest.TestCase):
    def test_phrase_shown_once_then_confirmed(self):
        setup = FirstSetup(Device.new("phone-1", "communicator"))
        shown = setup.show_phrase()
        self.assertIn("cloud", shown["photo_note"])
        with self.assertRaises(PermissionError):
            setup.show_phrase()
        positions = setup.i_saved_it()
        self.assertEqual(len(positions), 3)
        self.assertTrue(setup.confirm({p: shown["words"][p - 1] for p in positions}))
        self.assertEqual(setup.device.unlock().split(), shown["words"])

    def test_wrong_words_show_phrase_again_and_wallet_stays_closed(self):
        setup = FirstSetup(Device.new("phone-1", "communicator"))
        words = setup.show_phrase()["words"]
        positions = setup.i_saved_it()
        self.assertFalse(setup.confirm({p: "zoo" if words[p - 1] != "zoo" else "abandon" for p in positions}))
        self.assertFalse(setup.device.has_wallet())
        with self.assertRaises(PermissionError):
            Wallet(setup)
        self.assertEqual(setup.show_phrase()["words"], words)

    def test_phrase_can_be_shown_again_from_a_device(self):
        setup, phrase = finished_setup()
        wallet = Wallet(setup)
        self.assertEqual(" ".join(wallet.show_phrase_again("phone-1")), phrase)


class NeverLoseTest(unittest.TestCase):
    def test_losing_any_combination_of_devices_never_loses_the_wallet(self):
        kinds = ["communicator", "desktop", "watch"]
        for lost_count in range(0, 4):
            for lost in combinations(range(3), lost_count):
                setup, phrase = finished_setup()
                wallet = Wallet(setup)
                wallet.add_device(Device.new("desk-1", "desktop"), "phone-1")
                wallet.add_device(Device.new("watch-1", "watch"), "desk-1")
                ids = ["phone-1", "desk-1", "watch-1"]
                for i in lost:
                    wallet.report_lost(ids[i])
                new = GuidedRecovery(Device.new("new-1", kinds[0]))
                survivors = wallet.live_devices()
                if survivors:
                    got = new.from_surviving_device(wallet, survivors[0].device_id)
                else:
                    got = new.from_phrase(phrase)
                self.assertEqual(got, wallet.wallet_id, lost)
                self.assertEqual(new.device.unlock(), phrase)

    def test_phrase_restores_with_typing_variations(self):
        _, phrase = finished_setup()
        new = GuidedRecovery(Device.new("new-1", "watch"))
        self.assertEqual(new.from_phrase("  " + phrase.upper().replace(" ", "   ") + "\n"), wallet_id(phrase))

    def test_bad_phrase_restores_nothing(self):
        _, phrase = finished_setup()
        new = GuidedRecovery(Device.new("new-1", "desktop"))
        with self.assertRaises(ValueError):
            new.from_phrase(" ".join(phrase.split()[:11]))
        self.assertFalse(new.device.has_wallet())

    def test_new_device_needs_approval_from_a_device_with_the_wallet(self):
        setup, _ = finished_setup()
        wallet = Wallet(setup)
        wallet.report_lost("phone-1")
        with self.assertRaises(PermissionError):
            wallet.add_device(Device.new("x", "watch"), "phone-1")
        with self.assertRaises(PermissionError):
            wallet.add_device(Device.new("y", "watch"), "unknown")

    def test_single_device_gets_a_tip(self):
        setup, _ = finished_setup()
        wallet = Wallet(setup)
        self.assertTrue(wallet.tips())
        wallet.add_device(Device.new("desk-1", "desktop"), "phone-1")
        self.assertEqual(wallet.tips(), [])


class NonCustodialTest(unittest.TestCase):
    def test_sealed_wallet_opens_only_on_its_device(self):
        a, b = Device.new("a", "communicator"), Device.new("b", "desktop")
        blob = seal_to_device(a.device_key, b"secret words")
        self.assertEqual(open_on_device(a.device_key, blob), b"secret words")
        with self.assertRaises(SealError):
            open_on_device(b.device_key, blob)
        with self.assertRaises(SealError):
            open_on_device(a.device_key, blob[:-1] + bytes([blob[-1] ^ 1]))


if __name__ == "__main__":
    unittest.main()
