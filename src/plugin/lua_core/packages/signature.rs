//! ed25519 裸签名校验（目录索引与离线 bundle 共用）。

use super::PackageError;

/// 校验 `bytes` 的裸 64 字节 ed25519 签名（容忍末尾单个 LF/CRLF）。
///
/// 任一公钥通过即信任（多钥轮换）；签名不符/无可用公钥均返回 `signature_invalid`。
pub(crate) fn verify_bytes(
    bytes: &[u8],
    sig_file: &[u8],
    keys: &[[u8; 32]],
) -> Result<(), PackageError> {
    use ed25519_dalek::{Signature, VerifyingKey};
    if keys.is_empty() {
        return Err(PackageError::bad_gateway(
            "signature_invalid",
            "未配置目录验签公钥（lua_package_verify_keys 为空且无内置官方公钥）",
        ));
    }
    let raw: &[u8] = if sig_file.len() == 64 {
        sig_file
    } else {
        sig_file
            .strip_suffix(b"\r\n")
            .or_else(|| sig_file.strip_suffix(b"\n"))
            .unwrap_or(sig_file)
    };
    let arr: [u8; 64] = raw.try_into().map_err(|_| {
        PackageError::bad_gateway(
            "signature_invalid",
            format!(
                "index.json.sig 长度 {} 非 64（裸 ed25519 签名格式）",
                raw.len()
            ),
        )
    })?;
    let signature = Signature::from_bytes(&arr);
    for key in keys {
        let verifying = VerifyingKey::from_bytes(key).map_err(|e| {
            PackageError::bad_gateway("signature_invalid", format!("内置/配置公钥字节非法: {e}"))
        })?;
        if verifying.verify_strict(bytes, &signature).is_ok() {
            return Ok(());
        }
    }
    Err(PackageError::bad_gateway(
        "signature_invalid",
        "索引验签失败：无公钥通过（内容可能被篡改，或宿主公钥过旧）",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev_key() -> (ed25519_dalek::SigningKey, [u8; 32]) {
        let sk = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let vk = sk.verifying_key().to_bytes();
        (sk, vk)
    }

    #[test]
    fn verifies_and_rejects_tampering() {
        use ed25519_dalek::Signer;
        let (sk, vk) = dev_key();
        let bytes = b"{\"schema\":1}";
        let sig = sk.sign(bytes).to_bytes();
        verify_bytes(bytes, &sig, &[vk]).unwrap();
        assert_eq!(
            verify_bytes(b"{\"schema\":2}", &sig, &[vk])
                .unwrap_err()
                .code,
            "signature_invalid"
        );
        assert_eq!(
            verify_bytes(bytes, &sig, &[]).unwrap_err().code,
            "signature_invalid"
        );
    }

    #[test]
    fn tolerates_trailing_newline() {
        use ed25519_dalek::Signer;
        let (sk, vk) = dev_key();
        let bytes = b"index";
        let mut sig = sk.sign(bytes).to_bytes().to_vec();
        sig.push(b'\n');
        verify_bytes(bytes, &sig, &[vk]).unwrap();
    }
}
