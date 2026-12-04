use std::fmt;

/// How challenge parameters are written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChallengeStyle {
    /// `Bearer name="value", name="value"`, as Key Vault sends.
    #[default]
    Quoted,
    /// `Bearer name=value name=value`, as Azure Storage sends.
    Bare,
}

/// A `WWW-Authenticate: Bearer` challenge built from product-supplied
/// parameters, such as `authorization` and `resource` or `scope`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BearerChallenge {
    style: ChallengeStyle,
    params: Vec<(String, String)>,
}

impl BearerChallenge {
    /// An empty challenge in `style`.
    pub fn new(style: ChallengeStyle) -> Self {
        Self {
            style,
            params: Vec::new(),
        }
    }

    /// Appends a parameter.
    ///
    /// # Errors
    ///
    /// Returns [`ChallengeError`] when the name is not a token of letters,
    /// digits, `_` or `-`, or the value has quotes, backslashes, control
    /// characters, non-ASCII bytes, or (in bare style) spaces or commas.
    pub fn param(mut self, name: &str, value: &str) -> Result<Self, ChallengeError> {
        let name_ok = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
        if !name_ok {
            return Err(ChallengeError::InvalidName);
        }
        let value_ok = value.bytes().all(|byte| {
            (0x20..0x7f).contains(&byte)
                && !matches!(byte, b'"' | b'\\')
                && (self.style == ChallengeStyle::Quoted || !matches!(byte, b' ' | b','))
        });
        if !value_ok {
            return Err(ChallengeError::InvalidValue);
        }
        self.params.push((name.to_owned(), value.to_owned()));
        Ok(self)
    }
}

impl fmt::Display for BearerChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Bearer")?;
        for (index, (name, value)) in self.params.iter().enumerate() {
            match (self.style, index) {
                (ChallengeStyle::Quoted, 0) => write!(f, " {name}=\"{value}\"")?,
                (ChallengeStyle::Quoted, _) => write!(f, ", {name}=\"{value}\"")?,
                (ChallengeStyle::Bare, _) => write!(f, " {name}={value}")?,
            }
        }
        Ok(())
    }
}

/// A challenge parameter would produce an invalid or ambiguous header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengeError {
    /// The parameter name is not a plain token.
    InvalidName,
    /// The value cannot be written safely in the chosen style.
    InvalidValue,
}

impl fmt::Display for ChallengeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidName => "challenge parameter names must be letters, digits, '_' or '-'",
            Self::InvalidValue => "challenge parameter value cannot be written safely",
        })
    }
}

impl std::error::Error for ChallengeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_challenges_match_the_key_vault_shape() -> Result<(), ChallengeError> {
        let challenge = BearerChallenge::new(ChallengeStyle::Quoted)
            .param("authorization", "https://login.example.test/tenant")?
            .param("resource", "https://vault.example.test")?;
        assert_eq!(
            challenge.to_string(),
            r#"Bearer authorization="https://login.example.test/tenant", resource="https://vault.example.test""#
        );
        let scoped = BearerChallenge::new(ChallengeStyle::Quoted)
            .param("scope", "api://x/.default openid")?;
        assert_eq!(
            scoped.to_string(),
            r#"Bearer scope="api://x/.default openid""#
        );
        Ok(())
    }

    #[test]
    fn bare_challenges_match_azuifer_byte_for_byte() -> Result<(), ChallengeError> {
        let challenge = BearerChallenge::new(ChallengeStyle::Bare)
            .param(
                "authorization_uri",
                "https://login.microsoftonline.com/common/oauth2/authorize",
            )?
            .param("resource_id", "https://storage.azure.com")?;
        assert_eq!(
            challenge.to_string(),
            "Bearer authorization_uri=https://login.microsoftonline.com/common/oauth2/authorize resource_id=https://storage.azure.com"
        );
        assert_eq!(BearerChallenge::default().to_string(), "Bearer");
        Ok(())
    }

    #[test]
    fn header_injection_is_refused() {
        let quoted = || BearerChallenge::new(ChallengeStyle::Quoted);
        assert_eq!(
            quoted().param("", "x").err(),
            Some(ChallengeError::InvalidName)
        );
        assert_eq!(
            quoted().param("a b", "x").err(),
            Some(ChallengeError::InvalidName)
        );
        for value in ["a\"b", "a\\b", "a\r\nSet-Cookie: x", "caf\u{e9}"] {
            assert_eq!(
                quoted().param("resource", value).err(),
                Some(ChallengeError::InvalidValue),
                "{value:?}"
            );
        }
        let bare = BearerChallenge::new(ChallengeStyle::Bare);
        assert_eq!(
            bare.param("scope", "a b").err(),
            Some(ChallengeError::InvalidValue)
        );
    }
}
