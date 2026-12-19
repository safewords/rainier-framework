//! Format-preserving encryption: FF1 (NIST SP 800-38G) with AES-256.

use aes::Aes256;
use fpe::ff1::{FlexibleNumeralString, FF1};
use rainier_support::{Error, Result};

use crate::Key;

/// The largest radix FF1 accepts here: numerals are `u16`.
pub const MAX_RADIX: u32 = 1 << 16;

/// An FF1 permutation of numeral strings in one radix, under one [`Key`].
pub struct Ff1 {
    cipher: FF1<Aes256>,
    radix: u32,
}

impl Ff1 {
    /// FF1 over numerals `0..radix`, `2 <= radix <= 65536`.
    pub fn new(key: &Key, radix: u32) -> Result<Self> {
        if !(2..=MAX_RADIX).contains(&radix) {
            return Err(Error::internal(format!(
                "FF1 radix {radix} is not between 2 and {MAX_RADIX}"
            )));
        }
        let cipher = FF1::<Aes256>::new(key.bytes(), radix)
            .map_err(|_| Error::internal(format!("FF1 refused radix {radix}")))?;
        Ok(Self { cipher, radix })
    }

    /// The radix this permutation was built for.
    pub fn radix(&self) -> u32 {
        self.radix
    }

    /// Encrypt `numerals` under `tweak`. The result has the same length and radix.
    pub fn encrypt(&self, tweak: &[u8], numerals: &[u16]) -> Result<Vec<u16>> {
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
        let limit = radix.checked_pow(digits).ok_or_else(|| {
            Error::internal(format!(
                "radix {} to {digits} digits does not fit in 128 bits",
                self.radix
            ))
        })?;
        if value >= limit {
            return Err(Error::bad_request(format!(
                "the value does not fit in {digits} digits of radix {}",
                self.radix
            )));
        }
        let mut numerals = vec![0u16; digits as usize];
        for numeral in numerals.iter_mut().rev() {
            *numeral = (value % radix) as u16;
            value /= radix;
        }
        Ok(numerals)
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

impl std::fmt::Debug for Ff1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ff1").field("radix", &self.radix).finish_non_exhaustive()
    }
}
