#![cfg(feature = "fpe")]

use rainier_crypt::fpe::Ff1;
use rainier_crypt::Key;

fn ff1(radix: u32) -> Ff1 {
    Ff1::new(&Key::from_bytes([7; 32]), radix).expect("a valid radix")
}

#[test]
fn a_number_round_trips_and_keeps_its_width() {
    let ff1 = ff1(2);
    for value in [0u128, 1, 12_345, (1 << 80) - 1] {
        let sealed = ff1.encrypt_number(b"orders", value, 80).unwrap();
        assert!(sealed < 1 << 80);
        assert_eq!(ff1.decrypt_number(b"orders", sealed, 80).unwrap(), value);
    }
}

#[test]
fn the_same_number_under_another_tweak_is_unrelated() {
    let ff1 = ff1(2);
    let a = ff1.encrypt_number(b"order:1", 42, 64).unwrap();
    let b = ff1.encrypt_number(b"order:2", 42, 64).unwrap();
    assert_ne!(a, b);
    assert_ne!(ff1.decrypt_number(b"order:2", a, 64).unwrap(), 42);
}

#[test]
fn another_key_gives_another_permutation() {
    let a = ff1(2).encrypt_number(b"t", 42, 64).unwrap();
    let b = Ff1::new(&Key::from_bytes([8; 32]), 2).unwrap().encrypt_number(b"t", 42, 64).unwrap();
    assert_ne!(a, b);
}

#[test]
fn a_number_in_radix_16_keeps_its_digit_count() {
    let ff1 = ff1(16);
    let sealed = ff1.encrypt_number(b"", 0x4111_1111_1111, 12).unwrap();
    assert!(sealed < 16u128.pow(12));
    assert_eq!(ff1.decrypt_number(b"", sealed, 12).unwrap(), 0x4111_1111_1111);
}

#[test]
fn a_number_too_wide_for_its_digits_is_refused() {
    assert!(ff1(2).encrypt_number(b"", 1 << 64, 64).is_err());
    assert!(ff1(16).encrypt_number(b"", 1 << 24, 6).is_err());
}

#[test]
fn a_width_beyond_128_bits_is_refused() {
    assert!(ff1(2).encrypt_number(b"", 1, 129).is_err());
    assert!(ff1(16).encrypt_number(b"", 1, 33).is_err());
}

#[test]
fn a_domain_smaller_than_a_million_is_a_programming_error() {
    assert_eq!(ff1(16).encrypt_number(b"", 1, 4).unwrap_err().status(), 500);
    assert!(ff1(16).encrypt_number(b"", 1, 5).is_ok());
    assert_eq!(ff1(2).encrypt_number(b"", 1, 19).unwrap_err().status(), 500);
    assert!(ff1(2).encrypt_number(b"", 1, 20).is_ok());
}

#[test]
fn too_few_numerals_to_encrypt_is_a_programming_error() {
    assert_eq!(ff1(16).encrypt(b"", &[1, 2, 3, 4]).unwrap_err().status(), 500);
    assert!(ff1(16).encrypt(b"", &[1, 2, 3, 4, 5]).is_ok());
    // What is decrypted usually came from outside, so its length is the sender's fault.
    assert_eq!(ff1(16).decrypt(b"", &[1, 2, 3, 4]).unwrap_err().status(), 400);
}

#[test]
fn a_value_too_wide_for_its_digits_is_a_bad_request() {
    assert_eq!(ff1(16).encrypt_number(b"", 1 << 24, 6).unwrap_err().status(), 400);
}

#[test]
fn a_domain_of_exactly_2_to_the_128_holds_every_u128() {
    for (radix, digits) in [(2, 128), (16, 32), (256, 16), (65_536, 8)] {
        let ff1 = ff1(radix);
        for value in [0, 1, u128::MAX] {
            let sealed = ff1.encrypt_number(b"ids", value, digits).unwrap();
            assert_eq!(ff1.decrypt_number(b"ids", sealed, digits).unwrap(), value, "radix {radix}");
        }
    }
}

#[test]
fn a_numeral_outside_the_radix_is_refused() {
    assert!(ff1(8).encrypt(b"", &[0, 1, 2, 3, 4, 5, 6, 8]).is_err());
}

#[test]
fn a_radix_that_is_not_a_power_of_two_is_refused() {
    for radix in [3, 10, 36, 62, 65_535] {
        let refused = Ff1::new(&Key::from_bytes([7; 32]), radix).unwrap_err();
        assert_eq!(refused.status(), 500, "radix {radix}");
    }
    for radix in [2, 4, 8, 16, 32, 64, 256, 65_536] {
        assert!(Ff1::new(&Key::from_bytes([7; 32]), radix).is_ok(), "radix {radix}");
    }
}

#[test]
fn a_radix_outside_2_to_65536_is_refused() {
    assert!(Ff1::new(&Key::from_bytes([7; 32]), 1).is_err());
    assert!(Ff1::new(&Key::from_bytes([7; 32]), 65_537).is_err());
    assert!(Ff1::new(&Key::from_bytes([7; 32]), 65_536).is_ok());
}
