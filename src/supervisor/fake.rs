//! A computer that exists only in a test: no process is started, stopped or
//! closed.
use super::{Host, Member};
use crate::custom_engine::{CustomProfile, Launcher, ProgramToClose};
use anyhow::{Result, bail};
use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

pub(crate) struct Program {
    pub member: Member,
    /// It exits when asked to.
    pub obeys: bool,
    pub frees: u64,
    pub alive: bool,
}
pub(crate) struct World {
    pub start: Instant,
    pub seconds: u64,
    /// `None` cannot be read.
    pub listeners: Option<Vec<u32>>,
    pub answers: Option<bool>,
    pub running: Vec<Member>,
    pub tree_readable: bool,
    pub launches: u32,
    pub launch_fails: bool,
    pub resumed: Vec<u32>,
    pub stops: u32,
    /// Processes survive being ended.
    pub stuck: bool,
    pub ram: Option<u64>,
    pub gpu: Option<u64>,
    pub programs: Vec<Program>,
    pub asked: Vec<String>,
    pub forced: Vec<String>,
}
impl World {
    pub fn pass(&mut self, seconds: u64) {
        self.seconds += seconds;
    }
    pub fn now(&self) -> Instant {
        self.start + Duration::from_secs(self.seconds)
    }
    pub fn program(&mut self, path: &str, obeys: bool, frees: u64) {
        let pid = 9_000 + self.programs.len() as u32;
        self.programs.push(Program {
            member: Member {
                pid,
                created_at: 1,
                path: path.into(),
            },
            obeys,
            frees,
            alive: true,
        });
    }
    /// The launched server ends by itself.
    pub fn crash(&mut self) {
        self.running.clear();
        self.listeners = Some(vec![]);
        self.answers = Some(false);
    }
    /// The launched server listens and answers.
    pub fn serve(&mut self) {
        self.listeners = Some(vec![self.running.last().unwrap().pid]);
        self.answers = Some(true);
    }
    fn end(&mut self, pid: u32) {
        let mut freed = 0;
        for program in &mut self.programs {
            if program.member.pid == pid && program.alive {
                program.alive = false;
                freed += program.frees;
            }
        }
        self.ram = self.ram.map(|ram| ram + freed);
    }
}
#[derive(Clone)]
pub(crate) struct FakeHost(pub Arc<Mutex<World>>);
impl FakeHost {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(World {
            start: Instant::now(),
            seconds: 0,
            listeners: Some(vec![]),
            answers: Some(false),
            running: vec![],
            tree_readable: true,
            launches: 0,
            launch_fails: false,
            resumed: vec![],
            stops: 0,
            stuck: false,
            ram: Some(16_000),
            gpu: Some(500),
            programs: vec![],
            asked: vec![],
            forced: vec![],
        })))
    }
    pub fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}
impl Host for FakeHost {
    fn now(&self) -> Instant {
        self.world().now()
    }
    /// The creation time is the second the process was launched.
    fn age(&self, member: &Member) -> Duration {
        Duration::from_secs(self.world().seconds.saturating_sub(member.created_at))
    }
    fn listeners(&mut self, _: u16) -> Result<Vec<u32>> {
        match &self.world().listeners {
            Some(owners) => Ok(owners.clone()),
            None => bail!("unreadable"),
        }
    }
    fn answers(&mut self, _: &CustomProfile) -> Option<bool> {
        self.world().answers
    }
    fn launch(
        &mut self,
        _: &str,
        _: &Launcher,
        _: &Path,
        record: &mut dyn FnMut(&Member) -> Result<()>,
    ) -> Result<()> {
        let mut world = self.world();
        world.launches += 1;
        if world.launch_fails {
            bail!("refused");
        }
        let root = Member {
            pid: 100 + world.launches * 10,
            created_at: world.seconds,
            path: r"C:\Windows\System32\cmd.exe".into(),
        };
        record(&root)?;
        let server = Member {
            pid: root.pid + 1,
            created_at: world.seconds,
            path: r"D:\Server\python.exe".into(),
        };
        world.running = vec![root, server];
        Ok(())
    }
    fn resume(&mut self, member: &Member) -> Result<()> {
        self.world().resumed.push(member.pid);
        Ok(())
    }
    fn tree(&mut self, _: &str, known: &[Member]) -> Result<Vec<Member>> {
        let world = self.world();
        if !world.tree_readable {
            bail!("unreadable");
        }
        // Children are found through any known member that still runs.
        Ok(if known.iter().any(|m| world.running.contains(m)) {
            world.running.clone()
        } else {
            vec![]
        })
    }
    fn stop(&mut self, _: &str, _: &[Member]) -> Result<Vec<Member>> {
        let mut world = self.world();
        world.stops += 1;
        if !world.stuck {
            world.crash();
        }
        Ok(world.running.clone())
    }
    fn release(&mut self, _: &str) {}
    fn available_ram_mib(&mut self) -> Result<u64> {
        self.world().ram.ok_or_else(|| anyhow::anyhow!("no value"))
    }
    fn gpu_used_mib(&mut self) -> Result<u64> {
        self.world().gpu.ok_or_else(|| anyhow::anyhow!("no value"))
    }
    fn instances(&mut self, program: &ProgramToClose) -> Result<Vec<Member>> {
        Ok(self
            .world()
            .programs
            .iter()
            .filter(|other| other.alive && program.matches(&other.member.path))
            .map(|other| other.member.clone())
            .collect())
    }
    fn alive(&mut self, member: &Member) -> bool {
        self.world()
            .programs
            .iter()
            .any(|other| other.member == *member && other.alive)
    }
    fn ask_to_close(&mut self, member: &Member) -> Result<()> {
        let mut world = self.world();
        world.asked.push(member.path.clone());
        if world
            .programs
            .iter()
            .any(|other| other.member == *member && other.obeys)
        {
            world.end(member.pid);
        }
        Ok(())
    }
    fn force_end(&mut self, member: &Member) -> Result<()> {
        let mut world = self.world();
        world.forced.push(member.path.clone());
        world.end(member.pid);
        Ok(())
    }
    fn rotate_log(&mut self, _: &Path) -> Result<()> {
        Ok(())
    }
}
