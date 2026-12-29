import unittest

from reservation import formula


class ReservationDecoder(unittest.TestCase):
    def test_unmodelled_effects_and_uninitialised_flags_are_rejected(self):
        for code in (
            "480f43c2c3",  # cmovae before a flag definition
            "488901c3",    # memory write
            "4889f3c3",    # writes callee-saved rbx
            "480f",        # truncated instruction
            "4889c3",      # ModRM overlaps return
            "480f43c3",    # truncated conditional move
            "31c0c3c3",    # interior return
            "31c0",        # missing return
            "eb00c3",      # jump
            "e800000000c3",  # call
            "4889f090c3",  # unmodelled suffix
            "31c0" * 64 + "c3",
        ):
            with self.subTest(code=code), self.assertRaises(ValueError):
                formula(bytes.fromhex(code))


if __name__ == "__main__":
    unittest.main()
