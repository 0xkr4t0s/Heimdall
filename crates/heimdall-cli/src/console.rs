//! Where a command writes and reads, and how a failure is reported.

use std::io::{self, BufRead, Write};

/// A command's standard streams. `interactive` is whether the input is a terminal, which decides
/// how a password is read.
pub struct Console<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub input: &'a mut dyn BufRead,
    pub interactive: bool,
}

impl Console<'_> {
    /// `typer.echo(line)`.
    pub fn echo(&mut self, line: &str) -> Result<(), CliError> {
        writeln!(self.out, "{line}")?;
        Ok(())
    }

    /// `typer.echo(line, err=True)`.
    pub fn echo_err(&mut self, line: &str) -> Result<(), CliError> {
        writeln!(self.err, "{line}")?;
        Ok(())
    }

    /// One line of input without its line ending; `None` at the end of the input.
    pub fn read_line(&mut self) -> Result<Option<String>, CliError> {
        let mut line = String::new();
        if self.input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        Ok(Some(line))
    }

    /// `getpass.getpass(prompt)`: from the terminal without echo, or, when the input isn't one, as
    /// Python's fallback does: the prompt on the error stream and a line of the input.
    pub fn password(&mut self, prompt: &str) -> Result<String, CliError> {
        if self.interactive {
            return Ok(rpassword::prompt_password(prompt)?);
        }
        write!(self.err, "{prompt}")?;
        self.err.flush()?;
        match self.read_line()? {
            Some(line) => Ok(line),
            None => Err(CliError::Aborted),
        }
    }
}

/// Why a command stopped.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// `typer.BadParameter` (exit 2). `hint` names the option, as Click's `param_hint` does.
    #[error("{message}")]
    Usage { message: String, hint: Option<String> },
    /// What Python left to an uncaught exception, or a refusal that exits 1.
    #[error("{0}")]
    Failed(String),
    /// Click's `Abort`: the input ended at a prompt.
    #[error("Aborted!")]
    Aborted,
    #[error("{0}")]
    Io(#[from] io::Error),
}

impl CliError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self::Usage { message: message.into(), hint: None }
    }

    pub fn usage_for(hint: &str, message: impl Into<String>) -> Self {
        Self::Usage { message: message.into(), hint: Some(hint.to_owned()) }
    }

    pub fn failed(message: impl std::fmt::Display) -> Self {
        Self::Failed(message.to_string())
    }

    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage { .. } => 2,
            Self::Failed(_) | Self::Aborted | Self::Io(_) => 1,
        }
    }
}

/// Writes `err` as the command line reports it.
pub fn write_error(stream: &mut dyn Write, err: &CliError) -> io::Result<()> {
    match err {
        CliError::Usage { message, hint: None } => writeln!(stream, "Error: Invalid value: {message}"),
        CliError::Usage { message, hint: Some(hint) } => {
            writeln!(stream, "Error: Invalid value for {hint}: {message}")
        }
        CliError::Aborted => writeln!(stream, "\nAborted!"),
        CliError::Failed(message) => writeln!(stream, "error: {message}"),
        CliError::Io(e) => writeln!(stream, "error: {e}"),
    }
}
