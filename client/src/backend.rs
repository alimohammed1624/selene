//! Runs `setup/selene`, the one program that knows how to handle the VM, and
//! reads the JSON lines it prints.

use std::{
    ffi::{OsStr, OsString},
    rc::Rc,
};

use adw::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Vm {
    pub dir: String,
    /// installing, windows or ready. Nothing if there is no VM.
    pub stage: Option<String>,
    /// off, starting, running, stopping or paused.
    pub power: String,
    /// windows, desktop, play, window or stream: what shows the Windows session now.
    pub session: Option<String>,
    /// Windows ended the session of the single windows, because the last program closed.
    pub signed_out: bool,
    pub memory: u32,
    pub cpus: u32,
    pub resolution: Vec<u32>,
    pub version: Option<String>,
    pub disk_used: u64,
    /// What the VM takes from this computer's memory now, while it runs.
    pub memory_used: Option<u64>,
    pub suggested: Suggested,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Suggested {
    pub memory: u32,
    pub cpus: u32,
}

impl Vm {
    pub fn ready(&self) -> bool {
        self.stage.as_deref() == Some("ready")
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct App {
    pub id: String,
    pub name: String,
    /// program, store or game.
    pub kind: String,
    pub target: String,
    pub icon: Option<String>,
    pub prepared: Option<bool>,
    /// off, ready, used, unused, closed or replaced. Nothing if it can't be changed.
    pub gpu: Option<String>,
    pub added: bool,
}

impl App {
    pub fn is_game(&self) -> bool {
        self.kind == "game"
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Failure {
    pub text: String,
    pub code: Option<String>,
    /// Windows that kept Windows from shutting down.
    pub windows: Vec<String>,
    /// Which session those are in: windows or desktop.
    #[serde(rename = "where")]
    pub place: Box<str>,
    /// Programs to choose from when a game has several.
    pub programs: Vec<String>,
    /// It had worked, and ended only later.
    #[serde(skip)]
    pub late: bool,
}

impl Failure {
    fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    pub fn is(&self, code: &str) -> bool {
        self.code.as_deref() == Some(code)
    }
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Progress(String),
    /// Something to know before going on, but not a step.
    Note(String),
    /// Bytes that the Windows installation has written so far.
    Written(u64),
    /// How far the step that was reported last is.
    Detail(String),
    State(Box<Vm>),
    /// The command did what it was asked. It may go on, as long as a game is open.
    Result(Value),
    Error(Failure),
}

/// Reads one line of output. Lines of other programs are not JSON and don't count.
pub fn parse(line: &str) -> Option<Event> {
    let value: Value = serde_json::from_str(line).ok()?;
    fn read<T: DeserializeOwned>(value: &Value) -> Option<T> {
        T::deserialize(value).ok()
    }
    match value.get("type")?.as_str()? {
        "progress" => Some(Event::Progress(read(value.get("text")?)?)),
        "note" => Some(Event::Note(read(value.get("text")?)?)),
        "detail" => Some(Event::Detail(read(value.get("text")?)?)),
        "written" => Some(Event::Written(read(value.get("bytes")?)?)),
        "state" => Some(Event::State(Box::new(read(&value)?))),
        "error" => Some(Event::Error(read(&value)?)),
        "result" => Some(Event::Result(value)),
        _ => None,
    }
}

/// A command that is still running.
#[derive(Clone)]
pub struct Running(gio::Subprocess);

impl Running {
    /// Like Ctrl+C in a terminal.
    pub fn interrupt(&self) {
        self.0.send_signal(2);
    }
}

pub struct Selene {
    program: OsString,
}

impl Selene {
    pub fn new() -> Rc<Self> {
        Rc::new(Self { program: std::env::var_os("SELENE").unwrap_or_else(|| "selene".into()) })
    }

    fn spawn(&self, arguments: &[&str]) -> Result<gio::Subprocess, Failure> {
        let mut command: Vec<&OsStr> = arguments.iter().map(|argument| argument.as_ref()).collect();
        // Right after the command's name, because everything after "--" is a value.
        command.insert(1, "--json".as_ref());
        command.insert(0, &self.program);
        let flags = gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE;
        gio::Subprocess::newv(&command, flags)
            .map_err(|error| Failure::new(format!("The selene command could not be started: {error}. Run \"setup/selene install\" again.")))
    }

    /// Runs a command to its end. `started` gets a handle to it, `event` what it reports.
    pub async fn run_with(&self, arguments: &[&str], started: impl FnOnce(Running), mut event: impl FnMut(&Event)) -> Result<Value, Failure> {
        let process = self.spawn(arguments)?;
        started(Running(process.clone()));
        // Read errors at the same time, or a full pipe would stop the command.
        let errors = process.stderr_pipe().map(|pipe| glib::spawn_future_local(lines(pipe, |_| ())));
        let (mut result, mut failure) = (None, None);
        if let Some(pipe) = process.stdout_pipe() {
            lines(pipe, |line| {
                let Some(found) = parse(line) else { return };
                event(&found);
                match found {
                    Event::Result(value) => result = Some(value),
                    Event::Error(error) => failure = Some(error),
                    _ => (),
                }
            })
            .await;
        }
        let _ = process.wait_future().await;
        let said = match errors {
            Some(errors) => errors.await.unwrap_or_default(),
            None => String::new(),
        };
        match (failure, result) {
            (Some(failure), result) => Err(Failure { late: result.is_some(), ..failure }),
            (None, Some(value)) => Ok(value),
            (None, None) if said.trim().is_empty() => Err(Failure::new("The selene command stopped before it was done.")),
            (None, None) => Err(Failure::new(said.trim())),
        }
    }

    pub async fn run(&self, arguments: &[&str], event: impl FnMut(&Event)) -> Result<Value, Failure> {
        self.run_with(arguments, |_| (), event).await
    }

    /// Reports the VM's state now and whenever it changes, until the command ends.
    pub async fn watch(&self, mut changed: impl FnMut(Vm)) -> Result<(), Failure> {
        let process = self.spawn(&["status", "--watch"])?;
        // The command stops when this closes, which also happens if we crash.
        let _open = process.stdin_pipe();
        if let Some(pipe) = process.stdout_pipe() {
            lines(pipe, |line| {
                if let Some(Event::State(vm)) = parse(line) {
                    changed(*vm);
                }
            })
            .await;
        }
        let _ = process.wait_future().await;
        Ok(())
    }
}

/// Calls `each` for every line and returns the first few thousand characters.
async fn lines(pipe: gio::InputStream, mut each: impl FnMut(&str)) -> String {
    let (reader, mut all) = (gio::DataInputStream::new(&pipe), String::new());
    while let Ok(Some(line)) = reader.read_line_future(glib::Priority::DEFAULT).await {
        let line = String::from_utf8_lossy(&line);
        each(&line);
        if all.len() < 4000 {
            all.push_str(&line);
            all.push('\n');
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_command_prints() {
        assert_eq!(parse(r#"{"type": "progress", "text": "Starting Windows"}"#), Some(Event::Progress("Starting Windows".into())));
        assert_eq!(parse(r#"{"type": "written", "bytes": 42}"#), Some(Event::Written(42)));
        assert_eq!(parse(r#"{"type": "detail", "text": "Downloaded: 1.0 of 4.8 GB"}"#), Some(Event::Detail("Downloaded: 1.0 of 4.8 GB".into())));
        let Some(Event::Error(failure)) = parse(r#"{"type": "error", "text": "No", "code": null}"#) else { panic!() };
        assert!(!failure.is("memory") && failure.text == "No");
        let Some(Event::Error(failure)) = parse(r#"{"type": "error", "text": "No", "code": "programs-open", "windows": ["Paint"]}"#) else {
            panic!()
        };
        assert!(failure.is("programs-open") && failure.windows == ["Paint"]);
    }

    #[test]
    fn skips_the_output_of_other_programs() {
        for line in ["", "[INFO] connected", "{\"type\": \"later\"}", "42", "{"] {
            assert_eq!(parse(line), None);
        }
    }

    #[test]
    fn reads_a_vm_and_no_vm() {
        let state = |line| match parse(line) {
            Some(Event::State(vm)) => *vm,
            other => panic!("{other:?}"),
        };
        let vm = state(
            r#"{"type": "state", "dir": "/vm", "stage": "ready", "suggested": {"memory": 24, "cpus": 8}, "memory": 8, "cpus": 4,
            "resolution": [1920, 1080], "version": "1", "power": "off", "session": null, "disk_used": 5, "working": false}"#,
        );
        assert!(vm.ready() && vm.session.is_none() && vm.memory == 8);
        let none = state(r#"{"type": "state", "dir": "/vm", "stage": null, "suggested": {"memory": 24, "cpus": 8}}"#);
        assert!(!none.ready() && none.suggested.memory == 24);
    }
}
