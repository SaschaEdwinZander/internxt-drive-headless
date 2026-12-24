use super::prompt_line;
use drive_api::app_error::{AppError, Result};
use drive_api::service::{AuthService, CredentialsFileService};
use drive_api::stored_credentials::resolve_totp_code;
use std::path::Path;

pub fn cmd_create_credentials_file(
    cred_files: &dyn CredentialsFileService,
    output: &Path,
    email: Option<String>,
    secret: Option<String>,
    omit_secret: bool,
    totp_secret: Option<&str>,
) -> Result<()> {
    let email = match email {
        Some(e) => e,
        None => prompt_line("Internxt Email: ")?,
    };
    let password = rpassword::prompt_password("Internxt Password: ")?;
    let secret = match secret {
        Some(s) => s,
        None => {
            let s1 = rpassword::prompt_password("Encryption Secret: ")?;
            let s2 = rpassword::prompt_password("Confirm Encryption Secret: ")?;
            if s1 != s2 {
                return Err(AppError::Auth("Secrets do not match".into()));
            }
            s1
        }
    };

    cred_files.create_credentials_file_with_totp(
        output,
        &email,
        &password,
        &secret,
        omit_secret,
        totp_secret,
    )?;
    if omit_secret {
        println!(
            "Saved encrypted credentials file without embedded secret to {} (mode 0600)",
            output.display()
        );
    } else {
        println!(
            "Saved encrypted credentials file to {} (mode 0600)",
            output.display()
        );
    }
    Ok(())
}

pub async fn cmd_login(
    auth: &dyn AuthService,
    cred_files: &dyn CredentialsFileService,
    email: Option<String>,
    sso_url: Option<String>,
    tfa: Option<String>,
    credentials_file: Option<&Path>,
    totp_secret_file: Option<&Path>,
) -> Result<()> {
    if let Some(raw_url) = sso_url {
        let creds = auth.login_with_sso(&raw_url).await?;
        println!("Logged in via SSO as {}", creds.user.email);
        return Ok(());
    }

    if let Some(cred_path) = credentials_file {
        let (email, password) = cred_files.decrypt_credentials_file(cred_path)?;
        let check = auth.check_login_requirements(&email).await?;
        if check.use_opaque {
            return Err(AppError::Auth(
                "Account uses OPAQUE/SSO login, which cannot use password-based --credentials-file; run `internxt-drive-headless login --sso-url ...` instead".into(),
            ));
        }
        let tfa_code = if check.tfa_required {
            match tfa {
                Some(c) => Some(c),
                None => {
                    let embedded = cred_files.load_totp_secret(cred_path)?;
                    match resolve_totp_code(totp_secret_file, embedded.as_deref())? {
                        Some(code) => Some(code),
                        None => Some(prompt_line("2FA Code: ")?),
                    }
                }
            }
        } else {
            tfa
        };
        let creds = auth
            .login_with_password(&email, &password, &check.s_key, tfa_code)
            .await?;
        println!("Logged in as {} (from credentials file)", creds.user.email);
        return Ok(());
    }

    let email = match email {
        Some(e) => e,
        None => {
            println!("Open https://drive.internxt.com/login?universalLink=true for SSO,");
            println!(
                "or enter your email for password login (or paste internxt://login-success?...):"
            );
            let input = prompt_line("Email or internxt:// URL: ")?;
            if input.starts_with("internxt://") {
                return Box::pin(cmd_login(
                    auth,
                    cred_files,
                    None,
                    Some(input),
                    tfa,
                    None,
                    totp_secret_file,
                ))
                .await;
            }
            input
        }
    };

    let check = auth.check_login_requirements(&email).await?;
    if check.use_opaque {
        println!("Note: account uses OPAQUE/SSO login. Please sign in via browser:");
        println!("  https://drive.internxt.com/login?universalLink=true");
        let url = prompt_line("Paste callback internxt://login-success?... URL: ")?;
        return Box::pin(cmd_login(
            auth,
            cred_files,
            None,
            Some(url),
            None,
            None,
            totp_secret_file,
        ))
        .await;
    }

    let password = rpassword::prompt_password("Password: ")?;
    let tfa_code = if check.tfa_required {
        match tfa {
            Some(c) => Some(c),
            None => match resolve_totp_code(totp_secret_file, None)? {
                Some(code) => Some(code),
                None => Some(prompt_line("2FA Code: ")?),
            },
        }
    } else {
        tfa
    };

    let creds = auth
        .login_with_password(&email, &password, &check.s_key, tfa_code)
        .await?;
    println!("Logged in as {}", creds.user.email);
    Ok(())
}

pub async fn cmd_logout(auth: &dyn AuthService) -> Result<()> {
    auth.logout().await?;
    println!("Logged out and removed local credentials.");
    Ok(())
}
