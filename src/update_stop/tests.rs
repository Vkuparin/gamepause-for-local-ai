use super::*;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU32, Ordering},
    },
};

/// Programs that exist only in a test.
#[derive(Default)]
pub(crate) struct World {
    pub running: Vec<Found>,
    pub listeners: BTreeMap<u16, Vec<u32>>,
    pub unreadable_start: bool,
    pub refuses_to_stop: bool,
    pub launch_fails: bool,
    /// Port that listens once anything was launched.
    pub serves: Option<u16>,
    pub stopped: Vec<String>,
    pub launched: Vec<Launch>,
    pub waited: Duration,
}
#[derive(Clone, Default)]
pub(crate) struct FakeHost(pub Arc<Mutex<World>>);
impl FakeHost {
    pub fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
    pub fn run(&self, pid: u32, parent: u32, path: &str) {
        self.world().running.push(Found {
            pid,
            created_at: u64::from(pid),
            parent,
            path: path.into(),
        });
    }
}
impl Host for FakeHost {
    fn images(&mut self, name: &str) -> Result<Vec<Found>> {
        Ok(self
            .world()
            .running
            .iter()
            .filter(|process| file_name(&process.path).eq_ignore_ascii_case(name))
            .cloned()
            .collect())
    }
    fn process(&mut self, pid: u32) -> Result<Option<Found>> {
        Ok(self.world().running.iter().find(|p| p.pid == pid).cloned())
    }
    fn ancestors(&mut self, process: &Found) -> Result<Vec<Found>> {
        let world = self.world();
        let mut found: Vec<Found> = vec![];
        let mut parent = process.parent;
        while let Some(next) = world.running.iter().find(|p| p.pid == parent) {
            parent = next.parent;
            found.push(next.clone());
        }
        Ok(found)
    }
    fn descendants(&mut self, process: &Found) -> Result<Vec<Found>> {
        let world = self.world();
        let mut family = vec![process.pid];
        let mut found = vec![];
        for other in &world.running {
            if family.contains(&other.parent) {
                family.push(other.pid);
                found.push(other.clone());
            }
        }
        Ok(found)
    }
    fn listeners(&mut self, port: u16) -> Result<Vec<u32>> {
        Ok(self
            .world()
            .listeners
            .get(&port)
            .cloned()
            .unwrap_or_default())
    }
    fn launch_details(&mut self, process: &Found) -> Result<Launch> {
        if self.world().unreadable_start {
            bail!("access denied");
        }
        Ok(Launch {
            command_line: format!("\"{}\" serve --key=hunter2", process.path),
            directory: r"D:\Work".into(),
        })
    }
    fn stop(&mut self, process: &Found) -> Result<()> {
        let mut world = self.world();
        if world.refuses_to_stop {
            bail!("access denied");
        }
        world.stopped.push(process.path.clone());
        world.running.retain(|other| other != process);
        for owners in world.listeners.values_mut() {
            owners.retain(|pid| *pid != process.pid);
        }
        Ok(())
    }
    fn alive(&mut self, process: &Found) -> Result<bool> {
        Ok(self.world().running.contains(process))
    }
    fn launch(&mut self, launch: &Launch) -> Result<()> {
        let mut world = self.world();
        if world.launch_fails {
            bail!("not found");
        }
        world.launched.push(launch.clone());
        if let Some(port) = world.serves {
            world.listeners.insert(port, vec![999]);
        }
        Ok(())
    }
    fn wait(&mut self, time: Duration) {
        self.world().waited += time;
    }
}

const OLLAMA: Program<'_> = Program {
    name: "Ollama",
    images: &["ollama app.exe", "ollama.exe"],
    port: Some(11434),
};
struct Setup {
    folder: PathBuf,
    host: FakeHost,
}
impl Setup {
    fn new() -> Self {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let folder = std::env::temp_dir().join(format!(
            "gamepause-update-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&folder).unwrap();
        Self {
            folder,
            host: FakeHost::default(),
        }
    }
    fn path(&self) -> PathBuf {
        self.folder.join("state.update.json")
    }
    fn open(&self) -> UpdateStop {
        UpdateStop::open(self.path(), Box::new(self.host.clone()))
    }
    fn wanted(&self) -> UpdateStop {
        let mut update = self.open();
        update.reset(Phase::Wanted).unwrap();
        update
    }
}
impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn a_program_is_stopped_whole_and_started_again_once() {
    let setup = Setup::new();
    setup.host.run(10, 1, r"C:\Apps\ollama app.exe");
    setup.host.run(11, 10, r"C:\Apps\ollama.exe");
    setup.host.run(12, 11, r"C:\Apps\runner.exe");
    setup.host.run(50, 1, r"C:\Apps\other.exe");
    let mut update = setup.wanted();
    update.stop_program(&OLLAMA).unwrap();
    update.enter(Phase::Stopped).unwrap();
    assert!(update.notes().is_empty(), "{:?}", update.notes());
    assert_eq!(setup.host.world().running.len(), 1);
    // The start command can hold a key.
    let saved = std::fs::read_to_string(setup.path()).unwrap();
    assert!(!saved.contains("hunter2") && !saved.contains("serve"));

    // Also after GamePause or Windows restarted.
    let mut update = setup.open();
    assert_eq!(update.phase(), Phase::Stopped);
    setup.host.world().serves = Some(11434);
    assert!(update.start_again(&mut || false).is_empty());
    assert!(!update.owes_start());
    {
        let world = setup.host.world();
        assert_eq!(world.launched.len(), 1);
        assert!(world.launched[0].command_line.contains("ollama app.exe"));
        assert_eq!(world.launched[0].directory, r"D:\Work");
    }
    update.start_again(&mut || false);
    assert_eq!(setup.host.world().launched.len(), 1);
    update.reset(Phase::Off).unwrap();
    assert!(!setup.path().exists());
}

#[test]
fn what_an_updater_reopened_is_not_started_twice() {
    let setup = Setup::new();
    setup.host.run(10, 1, r"C:\Apps\ollama app.exe");
    let mut update = setup.wanted();
    update.stop_program(&OLLAMA).unwrap();
    setup.host.run(20, 1, r"C:\Apps\ollama app.exe");
    update.start_again(&mut || true);
    assert!(setup.host.world().launched.is_empty());
}

#[test]
fn a_program_that_could_not_be_started_again_is_left_running() {
    let setup = Setup::new();
    setup.host.run(10, 1, r"C:\Apps\ollama app.exe");
    setup.host.world().unreadable_start = true;
    let mut update = setup.wanted();
    update.stop_program(&OLLAMA).unwrap();
    assert!(setup.host.world().stopped.is_empty());
    assert!(update.notes()[0].contains("left running"));

    setup.host.world().unreadable_start = false;
    setup.host.world().refuses_to_stop = true;
    update.stop_program(&OLLAMA).unwrap();
    assert!(update.notes()[1].contains("still running"));
}

#[test]
fn a_failed_start_is_reported() {
    let setup = Setup::new();
    setup.host.run(10, 1, r"C:\Apps\ollama app.exe");
    let mut update = setup.wanted();
    update.stop_program(&OLLAMA).unwrap();
    setup.host.world().launch_fails = true;
    let failed = update.start_again(&mut || false);
    assert!(failed[0].contains("start it yourself"));
    assert!(!failed[0].contains("hunter2"));
}

#[test]
fn a_server_is_stopped_only_when_it_is_the_one_that_answered() {
    let setup = Setup::new();
    setup.host.run(10, 1, r"D:\Server\server.exe");
    setup.host.run(11, 10, r"D:\Server\python.exe");
    setup.host.run(12, 11, r"D:\Server\model.exe");
    setup.host.world().listeners.insert(9000, vec![11]);
    let mut update = setup.wanted();
    update.stop_server("Basalt", 9000, 77, false);
    assert!(setup.host.world().stopped.is_empty());
    assert!(update.notes()[0].contains("could not be identified"));

    update.reset(Phase::Wanted).unwrap();
    update.stop_server("Basalt", 9000, 11, false);
    assert_eq!(
        setup.host.world().stopped,
        [r"D:\Server\python.exe", r"D:\Server\model.exe"]
    );
    // Its launcher is not ended, only named.
    assert!(update.notes()[0].contains("server.exe started Basalt"));
    assert!(update.notes()[1].contains("start it yourself"));
    assert!(!update.owes_start());
}

#[test]
fn a_port_relay_is_never_stopped() {
    let setup = Setup::new();
    setup.host.run(11, 1, r"C:\Program Files\WSL\wslrelay.exe");
    setup.host.world().listeners.insert(9000, vec![11]);
    let mut update = setup.wanted();
    update.stop_server("Basalt", 9000, 11, false);
    assert!(setup.host.world().stopped.is_empty());
}

#[test]
fn an_unreadable_record_keeps_everything_stopped() {
    let setup = Setup::new();
    for text in ["{", r#"{"version":9,"phase":"off"}"#] {
        std::fs::write(setup.path(), text).unwrap();
        let update = setup.open();
        assert_eq!(update.phase(), Phase::Stopped);
        assert!(update.notes()[0].contains("start them yourself"));
    }
}

#[test]
fn only_an_ollama_server_is_worth_starting_again() {
    let launch = |line: &str| Launch {
        command_line: line.into(),
        directory: String::new(),
    };
    assert!(serves(&launch(r#""C:\My Apps\ollama.exe" serve"#)));
    assert!(serves(&launch(r"C:\My Apps\ollama.exe serve")));
    assert!(serves(&launch("ollama serve")));
    assert!(!serves(&launch("ollama run serve-model")));
    assert!(!serves(&launch(r#""C:\Apps\ollama.exe""#)));
}

#[test]
fn windows_reports_the_parents_of_a_real_process() {
    let (path, created_at) = crate::process_session::native::inventory_identity(std::process::id())
        .unwrap()
        .unwrap();
    let own = Found {
        pid: std::process::id(),
        created_at,
        parent: 0,
        path,
    };
    let parents = WindowsHost.ancestors(&own).unwrap();
    assert!(
        parents
            .iter()
            .all(|p| p.created_at <= created_at && p.pid != own.pid)
    );
}

/// A copy of a Windows tool under a name nothing else has, so that no other
/// program can match.
#[test]
fn a_real_program_is_stopped_and_started_again() {
    use std::os::windows::process::CommandExt;
    let setup = Setup::new();
    let image = format!("gamepause-update-test-{}.exe", std::process::id());
    let path = setup.folder.join(&image);
    std::fs::copy(r"C:\Windows\System32\PING.EXE", &path).unwrap();
    let mut child = std::process::Command::new(&path)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn()
        .unwrap();
    let images = [image.as_str()];
    let program = Program {
        name: "Test",
        images: &images,
        port: None,
    };
    let mut update = UpdateStop::open(setup.path(), Box::new(WindowsHost));
    update.reset(Phase::Wanted).unwrap();
    update.stop_program(&program).unwrap();
    let ended = child.try_wait().unwrap().is_some();
    let _ = child.kill();
    assert!(ended && update.notes().is_empty(), "{:?}", update.notes());
    // Its file can be replaced now.
    std::fs::OpenOptions::new().write(true).open(&path).unwrap();

    let failed = update.start_again(&mut || false);
    let running = WindowsHost.images(&image).unwrap();
    for process in &running {
        WindowsHost.stop(process).unwrap();
    }
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(running.len(), 1);
}
