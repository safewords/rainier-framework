//! Format-preserving encryption: FF1 (NIST SP 800-38G) with AES-256.
//!
//! Only power-of-two radixes are accepted.

use aes::Aes256;
use fpe::ff1::{FlexibleNumeralString, FF1};
use hkdf::Hkdf;
use rainier_support::{Error, Result};
use sha2::Sha256;

use crate::key::{Key, KEY_LEN};

/// The largest radix FF1 accepts here: numerals are `u16`.
pub const MAX_RADIX: u32 = 1 << 16;

/// The smallest domain, `radix^length`, the SP 800-38G Rev. 1 draft allows.
/// The published 2016 standard allows 100; this follows the stricter draft.
pub const MIN_DOMAIN: u128 = 1_000_000;

/// An FF1 permutation of numeral strings in one radix, under one [`Key`].
pub struct Ff1 {
    cipher: FF1<Aes256>,
    radix: u32,
}

impl Ff1 {
    /// FF1 over numerals `0..radix`, where `radix` is a power of two from 2 to
    /// 65536 (see the module docs), under an AES-256
    /// key derived from `key` for FF1 alone.
    pub fn new(key: &Key, radix: u32) -> Result<Self> {
        let hkdf = Hkdf::<Sha256>::new(Some(b"rainier-ff1"), key.bytes());
        let mut derived = [0u8; KEY_LEN];
        hkdf.expand(b"ff1-aes256", &mut derived)
            .map_err(|_| Error::internal("could not derive an FF1 key"))?;
        Self::with_raw_key(&derived, radix)
    }

    /// FF1 with `key` used directly as the AES-256 key, for interoperating
    /// with another implementation or checking published test vectors.
    pub fn with_raw_key(key: &[u8; KEY_LEN], radix: u32) -> Result<Self> {
        if !(2..=MAX_RADIX).contains(&radix) || !radix.is_power_of_two() {
            return Err(Error::internal(format!(
                "FF1 radix {radix} is not a power of two from 2 to {MAX_RADIX}"
            )));
        }
        let cipher = FF1::<Aes256>::new(key, radix)
            .map_err(|_| Error::internal(format!("FF1 refused radix {radix}")))?;
        Ok(Self { cipher, radix })
    }

    /// The radix this permutation was built for.
    #[must_use]
    pub fn radix(&self) -> u32 {
        self.radix
    }

    /// Encrypt `numerals` under `tweak`. The result has the same length and radix.
    ///
    /// Too few numerals for [`MIN_DOMAIN`] is an internal error: the width is
    /// the application's choice. [`decrypt`](Self::decrypt) reports it as a
    /// bad request instead, since what it is given usually came from outside.
    pub fn encrypt(&self, tweak: &[u8], numerals: &[u16]) -> Result<Vec<u16>> {
        let domain = u32::try_from(numerals.len())
            .ok()
            .and_then(|length| u128::from(self.radix).checked_pow(length));
        if domain.is_some_and(|domain| domain < MIN_DOMAIN) {
            return Err(Error::internal(format!(
                "{} numerals of radix {} is a domain below {MIN_DOMAIN}",
                numerals.len(),
                self.radix
            )));
        }
        let input = self.numeral_string(numerals)?;
        let output = self
            .cipher
            .encrypt(tweak, &input)
            .map_err(|e| Error::bad_request(format!("FF1 could not encrypt: {e}")))?;
        Ok(output.into())
    }

    /// Decrypt what [`encrypt`](Self::encrypt) produced under the same `tweak`.
    pub fn decrypt(&self, tweak: &[u8], numerals: &[u16]) -> Result<Vec<u16>> {
        let input = self.numeral_string(numerals)?;
        let output = self
            .cipher
            .decrypt(tweak, &input)
            .map_err(|e| Error::bad_request(format!("FF1 could not decrypt: {e}")))?;
        Ok(output.into())
    }

    /// Encrypt `value`, written as exactly `digits` numerals, most significant
    /// first. `value` must be below `radix^digits`, which must fit in a `u128`.
    pub fn encrypt_number(&self, tweak: &[u8], value: u128, digits: u32) -> Result<u128> {
        let numerals = self.numerals_of(value, digits)?;
        self.number_of(&self.encrypt(tweak, &numerals)?)
    }

    /// Decrypt what [`encrypt_number`](Self::encrypt_number) produced.
    pub fn decrypt_number(&self, tweak: &[u8], value: u128, digits: u32) -> Result<u128> {
        let numerals = self.numerals_of(value, digits)?;
        self.number_of(&self.decrypt(tweak, &numerals)?)
    }

    fn numeral_string(&self, numerals: &[u16]) -> Result<FlexibleNumeralString> {
        if numerals.iter().any(|&n| u32::from(n) >= self.radix) {
            return Err(Error::bad_request(format!(
                "a numeral is not below the radix {}",
                self.radix
            )));
        }
        Ok(FlexibleNumeralString::from(numerals.to_vec()))
    }

    fn numerals_of(&self, mut value: u128, digits: u32) -> Result<Vec<u16>> {
        let radix = u128::from(self.radix);
        match self.domain(digits)? {
            Domain::Below(limit) if limit < MIN_DOMAIN => {
                return Err(Error::internal(format!(
                    "{digits} digits of radix {} is a domain below {MIN_DOMAIN}",
                    self.radix
                )));
            }
            Domain::Below(limit) if value >= limit => {
                return Err(Error::bad_request(format!(
                    "the value does not fit in {digits} digits of radix {}",
                    self.radix
                )));
            }
            _ => {}
        }
        let mut numerals = vec![0u16; digits as usize];
        for numeral in numerals.iter_mut().rev() {
            *numeral = (value % radix) as u16;
            value /= radix;
        }
        Ok(numerals)
    }

    fn domain(&self, digits: u32) -> Result<Domain> {
        let radix = u128::from(self.radix);
        if let Some(limit) = radix.checked_pow(digits) {
            return Ok(Domain::Below(limit));
        }
        let exactly_2_to_128 = digits.checked_mul(self.radix.trailing_zeros()) == Some(128);
        if exactly_2_to_128 {
            return Ok(Domain::EveryU128);
        }
        Err(Error::internal(format!(
            "radix {} to {digits} digits does not fit in 128 bits",
            self.radix
        )))
    }

    fn number_of(&self, numerals: &[u16]) -> Result<u128> {
        let radix = u128::from(self.radix);
        numerals.iter().try_fold(0u128, |value, &n| {
            value
                .checked_mul(radix)
                .and_then(|v| v.checked_add(u128::from(n)))
                .ok_or_else(|| Error::internal("FF1 output does not fit in 128 bits"))
        })
    }
}

enum Domain {
    Below(u128),
    EveryU128,
}

impl std::fmt::Debug for Ff1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ff1").field("radix", &self.radix).finish_non_exhaustive()
    }
}
