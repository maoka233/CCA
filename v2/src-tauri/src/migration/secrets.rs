//! Read V1 secret envelopes in-process. Never launch Python or persist plaintext.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::Value;

pub(super) fn parse_json(bytes: &[u8]) -> Result<Value, String> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    serde_json::from_slice(bytes)
        .map_err(|e| format!("invalid JSON (line {}, column {})", e.line(), e.column()))
}

fn unwrap_envelope(value: Value) -> Result<Value, String> {
    if value.get("_cca_enc").is_none() {
        return Ok(value);
    }
    if value.get("_cca_enc").and_then(Value::as_u64) != Some(1)
        || value.get("v").and_then(Value::as_u64) != Some(1)
    {
        return Err("unsupported V1 secret envelope version".into());
    }
    let data = value
        .get("data")
        .and_then(Value::as_str)
        .ok_or("V1 secret envelope has no data")?;
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| "invalid V1 envelope base64")?;
    let bytes = match value.get("alg").and_then(Value::as_str) {
        Some("dpapi") => unprotect(&bytes)?,
        // Import-only compatibility with early V1. The destination is always the OS vault.
        Some("plain") => bytes,
        _ => return Err("unsupported V1 secret envelope algorithm".into()),
    };
    parse_json(&bytes)
}

pub(super) fn expose(value: Value) -> Result<Value, String> {
    let mut value = unwrap_envelope(value)?;
    let Some(object) = value.as_object_mut() else {
        return Ok(value);
    };
    if object
        .get("secrets")
        .and_then(|v| v.get("_cca_enc"))
        .is_none()
    {
        return Ok(value);
    }
    let fields = unwrap_envelope(object.remove("secrets").unwrap())?;
    let fields = fields
        .as_object()
        .ok_or("V1 field secrets are not an object")?;
    let mut env = match object.remove("env") {
        None | Some(Value::Null) => serde_json::Map::new(),
        Some(Value::Object(env)) => env,
        _ => return Err("V1 profile env is not an object".into()),
    };
    for (key, item) in fields {
        if key == "credentials" {
            object.insert(key.clone(), item.clone());
        } else {
            env.insert(key.clone(), item.clone());
        }
    }
    if !env.is_empty() {
        object.insert("env".into(), Value::Object(env));
    }
    Ok(value)
}

#[cfg(target_os = "windows")]
fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let len = u32::try_from(data.len()).map_err(|_| "V1 DPAPI envelope is too large")?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // DPAPI output is allocated by Windows and must be released with LocalFree.
    // https://learn.microsoft.com/windows/win32/api/dpapi/nf-dpapi-cryptunprotectdata
    unsafe {
        if CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        ) == 0
        {
            return Err(format!("V1 DPAPI decryption failed (Windows error {}); import on the original Windows account", std::io::Error::last_os_error().raw_os_error().unwrap_or(0)));
        }
        let bytes = if output.cbData == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
        };
        if !output.pbData.is_null() {
            LocalFree(output.pbData.cast());
        }
        Ok(bytes)
    }
}

#[cfg(not(target_os = "windows"))]
fn unprotect(_data: &[u8]) -> Result<Vec<u8>, String> {
    Err("V1 DPAPI credentials belong to the original Windows account; import there before transferring through a supported export".into())
}

#[cfg(test)]
pub(super) fn plain_envelope(value: &Value) -> Value {
    serde_json::json!({"_cca_enc":1,"alg":"plain","v":1,"data":STANDARD.encode(serde_json::to_vec(value).unwrap())})
}

#[cfg(all(test, target_os = "windows"))]
pub(super) fn dpapi_envelope(value: &Value) -> Value {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB},
    };
    let bytes = serde_json::to_vec(value).unwrap();
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let encoded = unsafe {
        assert_ne!(
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output
            ),
            0
        );
        let encoded = STANDARD.encode(std::slice::from_raw_parts(
            output.pbData,
            output.cbData as usize,
        ));
        LocalFree(output.pbData.cast());
        encoded
    };
    serde_json::json!({"_cca_enc":1,"alg":"dpapi","v":1,"data":encoded})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn accepts_bom_and_plain_envelope_without_losing_fields() {
        assert_eq!(
            parse_json(b"\xef\xbb\xbf{\"ok\":true}").unwrap(),
            json!({"ok":true})
        );
        let value = json!({"env":{"ANTHROPIC_BASE_URL":"https://example.invalid"},"secrets":plain_envelope(&json!({"ANTHROPIC_AUTH_TOKEN":"fixture","credentials":{"claudeAiOauth":{"accessToken":"fixture"}}}))});
        let exposed = expose(value).unwrap();
        assert_eq!(exposed["env"]["ANTHROPIC_AUTH_TOKEN"], "fixture");
        assert_eq!(
            exposed["env"]["ANTHROPIC_BASE_URL"],
            "https://example.invalid"
        );
        assert!(exposed.get("credentials").is_some());
        assert!(exposed.get("secrets").is_none());
    }
    #[test]
    fn unsupported_or_broken_envelopes_fail_without_echoing_the_payload() {
        for value in [
            json!({"_cca_enc":1,"v":2,"alg":"plain","data":"sensitive-fixture"}),
            json!({"_cca_enc":1,"v":1,"alg":"unknown","data":"e30="}),
            json!({"_cca_enc":1,"v":1,"alg":"plain","data":"sensitive-fixture"}),
        ] {
            let error = expose(value).unwrap_err();
            assert!(!error.contains("sensitive-fixture"));
        }
    }
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_dpapi_is_decrypted_in_process() {
        let value = json!({"tokens":{"access_token":"synthetic-fixture-only"}});
        assert_eq!(expose(dpapi_envelope(&value)).unwrap(), value);
        assert!(expose(json!({"_cca_enc":1,"alg":"dpapi","v":1,"data":"aW52YWxpZA=="})).is_err());
    }
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn foreign_dpapi_is_rejected_without_plaintext_fallback() {
        assert!(
            expose(json!({"_cca_enc":1,"alg":"dpapi","v":1,"data":"aW52YWxpZA=="}))
                .unwrap_err()
                .contains("original Windows account")
        );
    }
}
