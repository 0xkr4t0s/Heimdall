//! `create-operator` and `reset-totp` (heimdall-auth's service, in one transaction).

use heimdall_auth::NewOperator;
use heimdall_core::config::Settings;

use super::{runtime_db, settings};
use crate::{CliError, Console};

/// `heimdall create-operator [--username NAME]`: asks for the username when it isn't given (Click's
/// prompt), then the password twice (getpass), then creates the account.
pub async fn create_operator(
    username: Option<String>,
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    let username = match username {
        Some(name) => name,
        None => prompt(console, "Username")?,
    };
    let password = console.password("Password (12+ characters): ")?;
    if password != console.password("Repeat password: ")? {
        return Err(CliError::usage("passwords do not match"));
    }
    let settings = settings(environ)?;
    let db = runtime_db(&settings)?;
    let created = async {
        let mut tx = db.begin().await.map_err(CliError::failed)?;
        let new = heimdall_auth::service::create_operator(&mut tx, &username, &password)
            .await
            .map_err(CliError::failed)?;
        tx.commit().await.map_err(CliError::failed)?;
        Ok::<_, CliError>(new)
    }
    .await;
    db.close().await;
    print_totp(console, &created?)?;
    Ok(0)
}

/// `heimdall reset-totp USERNAME`.
pub async fn reset_totp(
    username: &str,
    console: &mut Console<'_>,
    settings: &Settings,
) -> Result<u8, CliError> {
    let db = runtime_db(settings)?;
    let reset = async {
        let mut tx = db.begin().await.map_err(CliError::failed)?;
        let new = heimdall_auth::service::reset_totp(&mut tx, username).await.map_err(CliError::failed)?;
        tx.commit().await.map_err(CliError::failed)?;
        Ok::<_, CliError>(new)
    }
    .await;
    db.close().await;
    print_totp(console, &reset?)?;
    Ok(0)
}

fn print_totp(console: &mut Console<'_>, new: &NewOperator) -> Result<(), CliError> {
    console.echo("Add this account to your authenticator app, then keep the secret offline:")?;
    console.echo(&format!("  secret: {}", new.totp_secret))?;
    console.echo(&format!("  uri:    {}", new.provisioning_uri))?;
    Ok(())
}

/// Click's `prompt`: `"<text>: "` on the output, asked again while the answer is empty; the end of
/// the input aborts.
fn prompt(console: &mut Console<'_>, text: &str) -> Result<String, CliError> {
    loop {
        write!(console.out, "{text}: ")?;
        console.out.flush()?;
        match console.read_line()? {
            None => return Err(CliError::Aborted),
            Some(line) if !line.is_empty() => return Ok(line),
            Some(_) => {}
        }
    }
}
