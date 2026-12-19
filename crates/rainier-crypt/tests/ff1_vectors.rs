#![cfg(feature = "fpe")]

use rainier_crypt::fpe::Ff1;
use rainier_crypt::Key;

const AES256_KEY: [u8; 32] = [
    0x2B, 0x7E, 0x15, 0x16, 0x28, 0xAE, 0xD2, 0xA6, 0xAB, 0xF7, 0x15, 0x88, 0x09, 0xCF, 0x4F, 0x3C,
    0xEF, 0x43, 0x59, 0xD8, 0xD5, 0x80, 0xAA, 0x4F, 0x7F, 0x03, 0x6D, 0x6F, 0x04, 0xFC, 0x6A, 0x94,
];

fn bits(text: &str) -> Vec<u16> {
    text.bytes().map(|b| u16::from(b - b'0')).collect()
}

fn assert_vector(tweak: &[u8], plain: &str, cipher: &str) {
    let ff1 = Ff1::with_raw_key(&AES256_KEY, 2).expect("radix 2");
    assert_eq!(ff1.encrypt(tweak, &bits(plain)).unwrap(), bits(cipher));
    assert_eq!(ff1.decrypt(tweak, &bits(cipher)).unwrap(), bits(plain));
}

fn tweak_0_to_254() -> Vec<u8> {
    (0..=254).collect()
}

#[test]
fn zcash_vector_1_zeros() {
    assert_vector(
        &[],
        "0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        "0000100100110101011101111111110011000001101100111110011101110101011010100100010011001111",
    );
}

#[test]
fn zcash_vector_2_chained() {
    assert_vector(
        &[],
        "0000100100110101011101111111110011000001101100111110011101110101011010100100010011001111",
        "1101101011010001100011110000010011001111110110011101010110100001111001000101011111011000",
    );
}

#[test]
fn zcash_vector_3_alternating() {
    assert_vector(
        &[],
        "0101010101010101010101010101010101010101010101010101010101010101010101010101010101010101",
        "0000111101000001111011010111011111110001100101000000001101101110100010010111001100100110",
    );
}

#[test]
fn zcash_vector_4_long_tweak() {
    assert_vector(
        &tweak_0_to_254(),
        "0101010101010101010101010101010101010101010101010101010101010101010101010101010101010101",
        "0111110110001000000111010110000100010101101000000011100111100100100010101101111010100011",
    );
}

#[test]
fn a_key_is_not_used_raw_as_the_aes_key() {
    let plain = bits(&"0".repeat(88));
    let raw = Ff1::with_raw_key(&AES256_KEY, 2).unwrap().encrypt(&[], &plain).unwrap();
    let derived = Ff1::new(&Key::from_bytes(AES256_KEY), 2).unwrap().encrypt(&[], &plain).unwrap();
    assert_ne!(raw, derived);
}
