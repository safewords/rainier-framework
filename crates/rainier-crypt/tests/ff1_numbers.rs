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
fn a_number_in_radix_10_keeps_its_digit_count() {
    let ff1 = ff1(10);
    let sealed = ff1.encrypt_number(b"", 4_111_111_111_111_111, 16).unwrap();
    assert!(sealed < 10u128.pow(16));
    assert_eq!(ff1.decrypt_number(b"", sealed, 16).unwrap(), 4_111_111_111_111_111);
}

#[test]
fn a_number_too_wide_for_its_digits_is_refused() {
    assert!(ff1(2).encrypt_number(b"", 1 << 64, 64).is_err());
    assert!(ff1(10).encrypt_number(b"", 1_000_000, 6).is_err());
}

#[test]
fn a_width_beyond_128_bits_is_refused() {
    assert!(ff1(2).encrypt_number(b"", 1, 129).is_err());
    assert!(ff1(10).encrypt_number(b"", 1, 40).is_err());
}

#[test]
fn a_domain_smaller_than_a_million_is_refused() {
    assert!(ff1(10).encrypt_number(b"", 1, 5).is_err());
    assert!(ff1(2).encrypt_number(b"", 1, 19).is_err());
    assert!(ff1(2).encrypt_number(b"", 1, 20).is_ok());
}

#[test]
fn a_numeral_outside_the_radix_is_refused() {
    assert!(ff1(10).encrypt(b"", &[0, 1, 2, 3, 4, 5, 10]).is_err());
}

#[test]
fn a_radix_outside_2_to_65536_is_refused() {
    assert!(Ff1::new(&Key::from_bytes([7; 32]), 1).is_err());
    assert!(Ff1::new(&Key::from_bytes([7; 32]), 65_537).is_err());
    assert!(Ff1::new(&Key::from_bytes([7; 32]), 65_536).is_ok());
}
