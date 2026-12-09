use aes::Aes256;
use cipher::{KeyIvInit, StreamCipher};
use ctr::Ctr128BE;

type Aes256Ctr = Ctr128BE<Aes256>;

/// Seekable AES-256-CTR decryption starting at `position` bytes from the beginning of the file.
/// Matches `decryptAtOffset` in `drive-desktop-linux`.
pub fn decrypt_at_offset(
    encrypted: &[u8],
    key: &[u8; 32],
    iv: &[u8; 16],
    position: u64,
) -> Vec<u8> {
    let partial_block = (position % 16) as usize;
    let start_block_number = (position / 16) as u128;

    let iv_int = u128::from_be_bytes(*iv);
    let offset_iv = iv_int.wrapping_add(start_block_number).to_be_bytes();

    let mut cipher = Aes256Ctr::new(key.into(), (&offset_iv).into());
    if partial_block > 0 {
        let mut discard = vec![0u8; partial_block];
        cipher.apply_keystream(&mut discard);
    }

    let mut out = encrypted.to_vec();
    cipher.apply_keystream(&mut out);
    out
}

pub struct CtrStreamCipher {
    cipher: Aes256Ctr,
}

impl CtrStreamCipher {
    pub fn new(key: &[u8; 32], iv: &[u8; 16]) -> Self {
        Self {
            cipher: Aes256Ctr::new(key.into(), iv.into()),
        }
    }

    pub fn apply_in_place(&mut self, buf: &mut [u8]) {
        self.cipher.apply_keystream(buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_node_ctr_full_and_unaligned_seek_vectors() {
        let key: [u8; 32] =
            hex::decode("db3f9013d3c6dbc65947f9b2eda62bb091fa462a6a9d40ef9c5dbc52f92cde65")
                .unwrap()
                .try_into()
                .unwrap();
        let iv: [u8; 16] = hex::decode("00112233445566778899aabbccddeeff")
            .unwrap()
            .try_into()
            .unwrap();
        let plaintext = hex::decode(
            "303132333435363738396162636465664142434445464748494a4b4c4d4e4f505152535455565758595a3031323334353637383921402324255e262a28295f2b",
        )
        .unwrap();
        let ciphertext = hex::decode(
            "69eb344bae6d4796be9482d19e859aecf1cd4dba28ad163ea6e8adacd7ba59b2b95205529db940fdc6eb110483aea7aecc5bb9b49c193887e1d0b8b6a4212a88",
        )
        .unwrap();

        // Full decrypt
        assert_eq!(decrypt_at_offset(&ciphertext, &key, &iv, 0), plaintext);

        // Unaligned seek across block boundary (offset 13, len 25)
        let pos = 13u64;
        let len = 25usize;
        let slice = decrypt_at_offset(
            &ciphertext[pos as usize..pos as usize + len],
            &key,
            &iv,
            pos,
        );
        assert_eq!(slice, plaintext[pos as usize..pos as usize + len]);

        // Encrypt roundtrip
        let mut buf = plaintext.clone();
        let mut enc = CtrStreamCipher::new(&key, &iv);
        enc.apply_in_place(&mut buf);
        assert_eq!(buf, ciphertext);
    }
}
