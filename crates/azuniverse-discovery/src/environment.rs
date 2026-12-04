use crate::{DiscoveryError, Secret, ServiceRegistry, endpoint_port, validate_value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    PowerShell,
    Cmd,
    Dotenv,
}

#[derive(Debug, Clone)]
pub struct IdentityEnvironment {
    endpoint: String,
    header: Secret,
}

impl IdentityEnvironment {
    pub fn new(
        endpoint: impl Into<String>,
        header: impl Into<String>,
    ) -> Result<Self, DiscoveryError> {
        let endpoint = endpoint.into();
        let header = header.into();
        endpoint_port(&endpoint)?;
        validate_value(&header)?;
        Ok(Self {
            endpoint,
            header: Secret(header),
        })
    }
}

#[derive(Debug, Default, Clone)]
pub struct EnvironmentOptions {
    pub identity: Option<IdentityEnvironment>,
    /// Path to the public CA bundle, not a path to the CA private key.
    pub ca_bundle: Option<String>,
}

/// Shell output contains secrets. It is not serializable and is redacted in Debug.
#[derive(Debug)]
pub struct EnvironmentExport(Secret);

impl EnvironmentExport {
    /// For explicit output to the local user only, never for logs or public API responses.
    pub fn expose(&self) -> &str {
        &self.0.0
    }
}

impl ServiceRegistry {
    /// Renders a consistent, sorted snapshot. An unsupported value fails the entire export.
    pub fn export(
        &self,
        shell: Shell,
        options: &EnvironmentOptions,
    ) -> Result<EnvironmentExport, DiscoveryError> {
        if let Some(path) = &options.ca_bundle {
            validate_value(path)?;
        }
        let mut values = self.connection_strings()?;
        if let Some(identity) = &options.identity {
            values.insert(
                "IDENTITY_ENDPOINT".to_owned(),
                Secret(identity.endpoint.clone()),
            );
            values.insert("IDENTITY_HEADER".to_owned(), identity.header.clone());
        }
        if let Some(ca) = &options.ca_bundle {
            values.insert("SSL_CERT_FILE".to_owned(), Secret(ca.clone()));
        }
        let mut result = String::new();
        for (name, value) in values {
            render(&mut result, shell, &name, &value.0)?;
        }
        Ok(EnvironmentExport(Secret(result)))
    }
}

fn render(out: &mut String, shell: Shell, name: &str, value: &str) -> Result<(), DiscoveryError> {
    match shell {
        Shell::Bash => {
            out.push_str("export ");
            out.push_str(name);
            out.push_str("='");
            out.push_str(&value.replace('\'', "'\\''"));
            out.push_str("'\n");
        }
        Shell::PowerShell => {
            out.push_str("$env:");
            out.push_str(name);
            out.push_str(" = '");
            for ch in value.chars() {
                if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                    out.push(ch);
                }
                out.push(ch);
            }
            out.push_str("'\n");
        }
        Shell::Cmd => {
            // Percent expansion runs before caret unescaping. Never emit a potentially
            // expanded value. This output is for interactive CMD with delayed expansion off.
            if value.contains('%') {
                return Err(DiscoveryError::CmdUnsupportedValue);
            }
            let line_start = out.len();
            out.push_str("set ");
            out.push_str(name);
            out.push('=');
            for ch in value.chars() {
                if matches!(ch, '^' | '"' | '&' | '|' | '<' | '>' | '(' | ')') {
                    out.push('^');
                }
                out.push(ch);
            }
            if out[line_start..].encode_utf16().count() > 8191 {
                return Err(DiscoveryError::CmdUnsupportedValue);
            }
            out.push_str("\r\n");
        }
        Shell::Dotenv => {
            out.push_str(name);
            out.push_str("=\"");
            for ch in value.chars() {
                if matches!(ch, '\\' | '"' | '$') {
                    out.push('\\');
                }
                out.push(ch);
            }
            out.push_str("\"\n");
        }
    }
    Ok(())
}
