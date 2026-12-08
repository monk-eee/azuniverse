#![forbid(unsafe_code)]

//! Combinatorial and randomized differential tests comparing `azuniverse_trace::Redactor`
//! against Azuifer's `mask_assignments` + `mask_schemes` + percent-decoded `query` oracle.
//!
//! Property under test: whenever the Azuifer reference oracle masks a credential sentinel,
//! `azuniverse_trace::Redactor` MUST also mask it (zero leaks), and redaction is idempotent.

use azuniverse_trace::Redactor;
use base64::{Engine as _, engine::general_purpose::STANDARD};

const SENTINEL: &str = "SENTINEL987654321XYZ";
const MASK: &str = "REDACTED";

const SENSITIVE_NAMES: [&str; 10] = [
    "sig",
    "signature",
    "sas",
    "sastoken",
    "token",
    "access_token",
    "accountkey",
    "key",
    "popreceipt",
    "x-ms-encryption-key",
];
const SENSITIVE_SCHEMES: [&str; 3] = ["sharedkeylite ", "sharedkey ", "bearer "];

/// Local oracle implementing Azuifer's `crates/azuifer-core/src/redact.rs` semantics.
struct AzuiferOracle {
    secrets: Vec<String>,
    names: Vec<String>,
}

impl AzuiferOracle {
    fn new<'a>(keys: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let mut secrets = Vec::new();
        for key in keys.into_iter().filter(|k| !k.is_empty()) {
            let encoded = STANDARD.encode(key);
            secrets.push(percent_encode_non_alnum(&encoded));
            secrets.push(encoded);
        }
        Self {
            secrets,
            names: Vec::new(),
        }
    }

    fn masking<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Self {
        self.names = names.into_iter().map(str::to_ascii_lowercase).collect();
        self
    }

    fn text(&self, input: &str) -> String {
        let mut output = input.to_owned();
        for secret in &self.secrets {
            output = output.replace(secret.as_str(), MASK);
        }
        oracle_mask_schemes(&oracle_mask_assignments(&output, &self.names))
    }

    fn query(&self, input: &str) -> String {
        if !input.contains('%') {
            return self.text(input);
        }
        let mut query = String::with_capacity(input.len());
        for (index, pair) in input.split('&').enumerate() {
            if index != 0 {
                query.push('&');
            }
            if let Some((name, _value)) = pair.split_once('=')
                && name.contains('%')
                && let Some(decoded) = percent_decode_utf8(name)
                && oracle_sensitive_names(&self.names)
                    .any(|secret| decoded.eq_ignore_ascii_case(secret))
            {
                query.push_str(name);
                query.push('=');
                query.push_str(MASK);
            } else {
                query.push_str(pair);
            }
        }
        self.text(&query)
    }
}

fn percent_encode_non_alnum(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(hex_upper(byte >> 4));
            out.push(hex_upper(byte & 0x0f));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'A' + (nibble - 10)),
        _ => '0',
    }
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(hi), Some(lo)) = (hex_val(hi), hex_val(lo))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn oracle_is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn oracle_is_value_end(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'&' | b'"' | b'\'' | b'>' | b'<')
}

fn oracle_sensitive_names(extra: &[String]) -> impl Iterator<Item = &str> {
    SENSITIVE_NAMES
        .into_iter()
        .chain(extra.iter().map(String::as_str))
}

fn oracle_mask_assignments(input: &str, extra: &[String]) -> String {
    let lower = input.to_ascii_lowercase().into_bytes();
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        let at_boundary = index == 0 || !oracle_is_name_byte(bytes[index - 1]);
        let value_start = oracle_sensitive_names(extra).find_map(|name| {
            if !at_boundary || !lower[index..].starts_with(name.as_bytes()) {
                return None;
            }
            let separator = index + name.len();
            match bytes.get(separator) {
                Some(b'=') => Some(separator + 1),
                Some(b':') => Some(
                    separator
                        + 1
                        + bytes[separator + 1..]
                            .iter()
                            .take_while(|byte| matches!(byte, b' ' | b'\t'))
                            .count(),
                ),
                _ => None,
            }
        });
        let Some(value_start) = value_start else {
            index += 1;
            continue;
        };
        let value_end = bytes[value_start..]
            .iter()
            .position(|byte| oracle_is_value_end(*byte))
            .map_or(bytes.len(), |offset| value_start + offset);
        output.push_str(&input[copied..value_start]);
        output.push_str(MASK);
        copied = value_end;
        index = value_end;
    }
    output.push_str(&input[copied..]);
    output
}

fn oracle_mask_schemes(input: &str) -> String {
    let lower = input.to_ascii_lowercase().into_bytes();
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        let at_boundary = index == 0 || !bytes[index - 1].is_ascii_alphanumeric();
        let scheme = SENSITIVE_SCHEMES
            .iter()
            .find(|scheme| at_boundary && lower[index..].starts_with(scheme.as_bytes()));
        let Some(scheme) = scheme else {
            index += 1;
            continue;
        };
        let credential_start = index + scheme.len();
        let credential_end = bytes[credential_start..]
            .iter()
            .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'"' | b'\''))
            .map_or(bytes.len(), |offset| credential_start + offset);
        output.push_str(&input[copied..credential_start]);
        output.push_str(MASK);
        copied = credential_end;
        index = credential_end;
    }
    output.push_str(&input[copied..]);
    output
}

fn assert_no_leak_vs_oracle(oracle: &AzuiferOracle, redactor: &Redactor, input: &str) {
    let oracle_text = oracle.text(input);
    let actual_text = redactor.text(input);
    if !oracle_text.contains(SENTINEL) {
        assert!(
            !actual_text.contains(SENTINEL),
            "text() LEAK on {input:?}\n  oracle: {oracle_text:?}\n  actual: {actual_text:?}"
        );
    }
    assert_eq!(
        redactor.text(&actual_text),
        actual_text,
        "text() non-idempotent on {input:?} -> {actual_text:?}"
    );

    let oracle_query = oracle.query(input);
    let actual_query = redactor.query(input);
    if !oracle_query.contains(SENTINEL) {
        assert!(
            !actual_query.contains(SENTINEL),
            "query() LEAK on {input:?}\n  oracle: {oracle_query:?}\n  actual: {actual_query:?}"
        );
    }
    assert_eq!(
        redactor.query(&actual_query),
        actual_query,
        "query() non-idempotent on {input:?} -> {actual_query:?}"
    );
}

#[test]
fn combinatorial_percent_prefix_and_chained_matrix_matches_oracle_without_leaks() {
    let oracle = AzuiferOracle::new([&b""[..]]).masking(["cachebust"]);
    let redactor = Redactor::new([&b""[..]]).masking(["cachebust"]);

    let prefixes = ["", "%", "foo%", "&", " ", "\t", ":-", "<", ">", "\"", "'"];
    let names = [
        "sig",
        "token",
        "access_token",
        "accountkey",
        "key",
        "pop%72eceipt",
        "%73ig",
        "cachebust",
    ];
    let separators = ["=", ":", ": ", ":\t", "\t=", "= ", " = "];
    let joiners = ["", " ", ":-", "%", "foo:", "<", "&"];
    let schemes = ["bearer ", "SharedKey ", "SharedKeyLite ", "Bearer\t"];

    // 1. Percent-prefixed and boundary-prefixed single assignments.
    let mut checked = 0usize;
    for prefix in prefixes {
        for name in names {
            for sep in separators {
                let input = format!("{prefix}{name}{sep}{SENTINEL} tail");
                assert_no_leak_vs_oracle(&oracle, &redactor, &input);
                checked += 1;
            }
        }
    }

    // 2. Assignment -> joiner -> scheme -> SECRET (covers accountkey= :-SharedKeyLite SECRET,
    //    pop%72eceipt=%bearer SECRET, sig=foo bearer &SECRET, etc.).
    for name in names {
        for sep in separators {
            for joiner in joiners {
                for scheme in schemes {
                    for lead in ["", "<", "&", "\""] {
                        let input = format!("{name}{sep}{joiner}{scheme}{lead}{SENTINEL}");
                        assert_no_leak_vs_oracle(&oracle, &redactor, &input);
                        checked += 1;
                    }
                }
            }
        }
    }

    // 3. Assignment -> joiner -> assignment -> SECRET (covers sig\t=cachebust:\tSECRET).
    let inner_names = ["cachebust", "token", "sig", "%73ig", "key"];
    let inner_seps = ["=", ":", ": ", ":\t", "= "];
    for outer in ["sig", "accountkey", "pop%72eceipt", "token"] {
        for osep in ["=", "\t=", "= ", ": "] {
            for joiner in ["", " ", ":", "%", "foo:", "<"] {
                for inner in inner_names {
                    for isep in inner_seps {
                        let input = format!("{outer}{osep}{joiner}{inner}{isep}{SENTINEL}");
                        assert_no_leak_vs_oracle(&oracle, &redactor, &input);
                        checked += 1;
                    }
                }
            }
        }
    }

    // 4. Scheme -> joiner -> assignment -> SECRET and scheme -> joiner -> scheme -> SECRET.
    for outer in schemes {
        for joiner in ["", "foo:", "a&", "<", "%", ":-"] {
            for inner in inner_names {
                for isep in inner_seps {
                    let input = format!("{outer}{joiner}{inner}{isep}{SENTINEL}");
                    assert_no_leak_vs_oracle(&oracle, &redactor, &input);
                    checked += 1;
                }
            }
            for inner_scheme in schemes {
                for tail in ["", " rest", "&next=1"] {
                    let input = format!("{outer}{joiner}{inner_scheme}{SENTINEL}{tail}");
                    assert_no_leak_vs_oracle(&oracle, &redactor, &input);
                    checked += 1;
                }
            }
        }
    }

    assert!(checked > 10_000, "expected >10k cases, checked {checked}");
}

struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[(self.next() as usize) % items.len()]
    }
}

#[test]
fn randomized_adversarial_differential_against_azuifer_oracle_has_zero_leaks() {
    let key = b"0123456789abcdef0123456789abcdef+/";
    let oracle = AzuiferOracle::new([&key[..]]).masking(["cachebust"]);
    let redactor = Redactor::new([&key[..]]).masking(["cachebust"]);

    let tokens = [
        "sig",
        "SIG",
        "%73ig",
        "%53ig",
        "token",
        "access_token",
        "accountkey",
        "key",
        "popreceipt",
        "pop%72eceipt",
        "x-ms-encryption-key",
        "cachebust",
        "cache%62ust",
        "bearer",
        "Bearer",
        "SharedKey",
        "SharedKeyLite",
        "foo",
        "bar",
        "acct",
        "=",
        ":",
        " ",
        "\t",
        "%",
        "&",
        "<",
        ">",
        "\"",
        "'",
        "-",
        "_",
        ".",
        "/",
        ":-",
        "\\\"",
        "\n",
    ];

    let mut rng = XorShift64(0xA201_F021_CAFE_BEEF);
    for _ in 0..25_000 {
        let len = 2 + (rng.next() as usize % 10);
        let mut input = String::new();
        let sentinel_pos = (rng.next() as usize) % (len + 1);
        for step in 0..=len {
            if step == sentinel_pos {
                input.push_str(SENTINEL);
            }
            if step < len {
                input.push_str(rng.pick(&tokens));
            }
        }
        assert_no_leak_vs_oracle(&oracle, &redactor, &input);
    }

    // Also verify configured key encodings are never leaked in randomized contexts.
    let key_b64 = STANDARD.encode(key);
    let key_pct = percent_encode_non_alnum(&key_b64);
    for _ in 0..2_000 {
        let prefix = rng.pick(&tokens);
        let mid = rng.pick(&tokens);
        let suffix = rng.pick(&tokens);
        let input = format!("{prefix}{key_b64}{mid}{key_pct}{suffix}");
        let out_t = redactor.text(&input);
        assert!(!out_t.contains(&key_b64) && !out_t.contains(&key_pct));
        let out_q = redactor.query(&input);
        assert!(!out_q.contains(&key_b64) && !out_q.contains(&key_pct));
    }
}
