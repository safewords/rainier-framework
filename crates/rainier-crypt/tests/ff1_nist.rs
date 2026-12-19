#![cfg(feature = "fpe")]

use rainier_crypt::fpe::Ff1;
use rainier_crypt::Key;

const NIST_AES256_KEY: [u8; 32] = [
    0x2B, 0x7E, 0x15, 0x16, 0x28, 0xAE, 0xD2, 0xA6, 0xAB, 0xF7, 0x15, 0x88, 0x09, 0xCF, 0x4F, 0x3C,
    0xEF, 0x43, 0x59, 0xD8, 0xD5, 0x80, 0xAA, 0x4F, 0x7F, 0x03, 0x6D, 0x6F, 0x04, 0xFC, 0x6A, 0x94,
];

fn nist(radix: u32) -> Ff1 {
    Ff1::new(&Key::from_bytes(NIST_AES256_KEY), radix).expect("a valid radix")
}

fn digits(text: &str) -> Vec<u16> {
    text.chars().map(|c| c.to_digit(36).expect("base 36") as u16).collect()
}

#[test]
fn nist_sample_7_radix_10_no_tweak() {
    let ff1 = nist(10);
    let ct = ff1.encrypt(&[], &digits("0123456789")).unwrap();
    assert_eq!(ct, digits("6657667009"));
    assert_eq!(ff1.decrypt(&[], &ct).unwrap(), digits("0123456789"));
}

#[test]
fn nist_sample_8_radix_10_with_tweak() {
    let ff1 = nist(10);
    let tweak = [0x39, 0x38, 0x37, 0x36, 0x35, 0x34, 0x33, 0x32, 0x31, 0x30];
    let ct = ff1.encrypt(&tweak, &digits("0123456789")).unwrap();
    assert_eq!(ct, digits("1001623463"));
    assert_eq!(ff1.decrypt(&tweak, &ct).unwrap(), digits("0123456789"));
}

#[test]
fn nist_sample_9_radix_36_with_tweak() {
    let ff1 = nist(36);
    let tweak = [0x37, 0x37, 0x37, 0x37, 0x70, 0x71, 0x72, 0x73, 0x37, 0x37, 0x37];
    let ct = ff1.encrypt(&tweak, &digits("0123456789abcdefghi")).unwrap();
    assert_eq!(ct, digits("xs8a0azh2avyalyzuwd"));
    assert_eq!(ff1.decrypt(&tweak, &ct).unwrap(), digits("0123456789abcdefghi"));
}
