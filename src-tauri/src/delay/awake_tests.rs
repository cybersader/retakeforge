use super::*;
use std::io::{BufRead, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64};

#[derive(Default)]
struct FakeClock(AtomicU64, AtomicU64);
impl Clock for FakeClock {
    fn now(&self) -> u64 {
        self.0.load(SeqCst)
    }
    fn slept(&self) -> u64 {
        self.1.load(SeqCst)
    }
}
#[derive(Clone, Default)]
struct Desk {
    held: Arc<AtomicI32>,
    asked: Arc<AtomicU32>,
    refuse: Arc<AtomicBool>,
    restarted: Arc<AtomicBool>,
}
struct Held(Desk);
impl Drop for Held {
    fn drop(&mut self) {
        self.0.held.fetch_sub(1, SeqCst);
    }
}
impl System for Desk {
    type Hold = Held;
    async fn hold(&self) -> Result<Held, String> {
        self.asked.fetch_add(1, SeqCst);
        if self.refuse.load(SeqCst) {
            return Err("refused".into());
        }
        self.held.fetch_add(1, SeqCst);
        Ok(Held(self.clone()))
    }
}
impl Hold for Held {
    async fn alive(&self) -> bool {
        !self.0.restarted.swap(false, SeqCst)
    }
    async fn release(self) {}
}
struct Bench {
    clock: Arc<FakeClock>,
    awake: Arc<Awake>,
    desk: Desk,
    task: tokio::task::JoinHandle<()>,
}
impl Bench {
    fn new() -> Self {
        let clock = Arc::new(FakeClock::default());
        let awake = Arc::new(Awake::new(clock.clone()));
        let desk = Desk::default();
        let task = tokio::spawn(awake.clone().run(desk.clone()));
        Self {
            clock,
            awake,
            desk,
            task,
        }
    }
    /// `report` is what the window keeps saying, or `None` if it went quiet.
    async fn pass(&self, seconds: u64, report: Option<bool>, picture: bool) {
        for second in 0..seconds {
            self.clock.0.fetch_add(1000, SeqCst);
            if let Some(running) = report.filter(|_| second % 5 == 0) {
                self.awake.report(running);
            }
            if picture {
                self.awake.picture();
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    fn held(&self) -> bool {
        let held = self.desk.held.load(SeqCst);
        assert!((0..=1).contains(&held), "{held} requests at once");
        held == 1
    }
}

#[tokio::test(start_paused = true)]
async fn held_from_the_first_fill_until_live_delay_ends() {
    let b = Bench::new();
    b.pass(60, None, false).await;
    assert!(!b.held(), "never in setup");
    b.awake.report(true);
    b.pass(1, None, false).await;
    assert!(b.held(), "filling");
    b.pass(8 * 3600, Some(true), true).await;
    assert!(b.held(), "a whole day of practice");
    assert_eq!(b.desk.asked.load(SeqCst), 1);
    b.awake.report(false);
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(!b.held(), "at once after Stop");
    b.pass(60, Some(false), false).await;
    assert!(!b.held());
    b.pass(2, Some(true), false).await;
    assert!(b.held(), "the next start");
    b.awake.close();
    b.pass(2, None, false).await;
    assert!(!b.held() && b.task.is_finished(), "the window is gone");
}

#[tokio::test(start_paused = true)]
async fn a_window_that_goes_quiet_does_not_keep_the_screen_on() {
    let b = Bench::new();
    b.pass(31, Some(true), true).await;
    assert!(b.held());
    b.pass(10, None, true).await;
    assert!(b.held());
    b.pass(15, None, true).await;
    assert!(!b.held());
    b.pass(2, Some(true), true).await;
    assert!(b.held(), "it was only slow");
}

#[tokio::test(start_paused = true)]
async fn a_long_wait_for_video_lets_the_screen_go_dark_until_video_is_back() {
    let b = Bench::new();
    b.pass(60, Some(true), true).await;
    b.pass(14 * 60, Some(true), false).await;
    assert!(b.held(), "a short outage");
    b.pass(2 * 60, Some(true), false).await;
    assert!(!b.held(), "a long one");
    b.pass(5, Some(true), true).await;
    assert!(b.held(), "delayed video is back");
}

#[tokio::test(start_paused = true)]
async fn coming_back_after_a_sleep_gets_its_full_time() {
    let b = Bench::new();
    b.pass(60, Some(true), true).await;
    b.pass(14 * 60, Some(true), false).await;
    b.clock.1.fetch_add(8 * 3_600_000, SeqCst);
    b.pass(6 * 60, Some(true), false).await;
    assert!(b.held());
    b.pass(10 * 60, Some(true), false).await;
    assert!(!b.held());
}

#[tokio::test(start_paused = true)]
async fn a_refusal_is_asked_again_calmly_and_a_restarted_desktop_is_asked_anew() {
    let b = Bench::new();
    b.desk.refuse.store(true, SeqCst);
    b.pass(60, Some(true), true).await;
    assert!(!b.held() && b.awake.refused.load(SeqCst));
    assert!((2..=7).contains(&b.desk.asked.load(SeqCst)));
    b.desk.refuse.store(false, SeqCst);
    b.pass(12, Some(true), true).await;
    assert!(b.held() && !b.awake.refused.load(SeqCst));
    let asked = b.desk.asked.load(SeqCst);
    b.desk.restarted.store(true, SeqCst);
    b.pass(12, Some(true), true).await;
    assert!(b.held());
    assert_eq!(b.desk.asked.load(SeqCst), asked + 1);
}

// From here on: this system's own request, made by a real second process and read back from the
// system itself.

const CHILD: &str = "RETAKEFORGE_TEST_AWAKE_CHILD";

/// Does nothing in a normal test run. The tests below start it as a separate process.
#[tokio::test]
async fn in_a_second_process() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let clock = Arc::new(retakeforge::host_sleep::HostClock::start());
    let awake = Arc::new(Awake::new(clock));
    let task = tokio::spawn(awake.clone().run(super::super::awake_system::Host));
    let lines = tokio::task::spawn_blocking(move || {
        for line in std::io::stdin().lock().lines() {
            match line.unwrap().as_str() {
                "close" => awake.close(),
                report => awake.report(report == "run"),
            }
        }
    });
    let _ = tokio::join!(task, lines);
}

struct Second(Child);
impl Second {
    fn start(environment: &[(&str, String)]) -> Self {
        let name = module_path!().split_once("::").unwrap().1;
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .arg(format!("{name}::in_a_second_process"))
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        for (key, value) in environment {
            command.env(key, value);
        }
        Self(command.spawn().unwrap())
    }
    fn say(&mut self, line: &str) {
        writeln!(self.0.stdin.as_mut().unwrap(), "{line}").unwrap();
    }
}
impl Drop for Second {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(list: &impl Fn() -> String, held: bool, when: &str) {
    let mut last = String::new();
    for _ in 0..150 {
        last = list();
        if last.contains(super::super::awake_system::REASON) == held {
            println!("--- {when}\n{last}");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("{when}: expected held = {held}\n{last}");
}

fn the_system_agrees(environment: &[(&str, String)], list: impl Fn() -> String) {
    wait_until(&list, false, "before");
    let mut app = Second::start(environment);
    app.say("run");
    wait_until(&list, true, "while Live Delay runs");
    app.say("stop");
    wait_until(&list, false, "after Stop");
    app.say("run");
    wait_until(&list, true, "running again");
    app.0.kill().unwrap();
    app.0.wait().unwrap();
    wait_until(&list, false, "after the process was killed");
    let mut app = Second::start(environment);
    app.say("run");
    wait_until(&list, true, "a new process");
    app.say("close");
    wait_until(&list, false, "after the window closed");
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[test]
fn the_system_lists_the_request_only_while_live_delay_runs() {
    let (program, args) = if cfg!(windows) {
        ("powercfg", ["/requests"].as_slice())
    } else {
        ("pmset", ["-g", "assertions"].as_slice())
    };
    the_system_agrees(&[], || {
        let output = Command::new(program).args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    });
}

/// A stand-in for the desktop on a private bus, so no test touches a real session. Like KDE Plasma
/// and GNOME, it forgets a request when the connection that made it closes.
#[cfg(target_os = "linux")]
mod stand_in {
    use super::*;
    use futures_util::StreamExt;
    use std::collections::BTreeMap;
    use std::io::BufReader;

    type List = Arc<Mutex<BTreeMap<u32, (String, String)>>>;
    struct Service(List, Arc<AtomicU32>);
    #[zbus::interface(name = "org.freedesktop.ScreenSaver")]
    impl Service {
        async fn inhibit(
            &self,
            #[zbus(header)] header: zbus::message::Header<'_>,
            app: &str,
            why: &str,
        ) -> u32 {
            let mut list = self.0.lock().unwrap();
            let cookie = list.keys().last().map_or(1, |last| last + 1);
            let from = header.sender().unwrap().to_string();
            list.insert(cookie, (from, format!("{app}: {why}")));
            cookie
        }
        #[zbus(name = "UnInhibit")]
        async fn un_inhibit(&self, cookie: u32) {
            self.0.lock().unwrap().remove(&cookie);
        }
        async fn simulate_user_activity(&self) {
            // It only counts after the request is gone.
            assert!(self.0.lock().unwrap().is_empty());
            self.1.fetch_add(1, SeqCst);
        }
    }
    async fn desktop(
        address: &str,
        list: List,
        restarts: Arc<AtomicU32>,
    ) -> zbus::Result<zbus::Connection> {
        let connection = zbus::connection::Builder::address(address)?
            .serve_at(
                "/org/freedesktop/ScreenSaver",
                Service(list.clone(), restarts),
            )?
            .name("org.freedesktop.ScreenSaver")?
            .build()
            .await?;
        let bus = zbus::fdo::DBusProxy::new(&connection).await?;
        let mut changes = bus.receive_name_owner_changed().await?;
        tokio::spawn(async move {
            while let Some(change) = changes.next().await {
                let change = change.args().unwrap();
                if change.new_owner().is_none() {
                    let gone = change.name().as_str();
                    list.lock().unwrap().retain(|_, (from, _)| from != gone);
                }
            }
        });
        Ok(connection)
    }
    struct Bus(Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn the_desktop_lists_the_request_only_while_live_delay_runs() {
        let mut bus = Bus(Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("this test needs dbus-daemon"));
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_string();
        let show = |list: &List| format!("{:?}", list.lock().unwrap());

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let list = List::default();
        let restarts = Arc::new(AtomicU32::new(0));
        let service = runtime
            .block_on(desktop(&address, list.clone(), restarts.clone()))
            .unwrap();
        let environment = [("DBUS_SESSION_BUS_ADDRESS", address.clone())];
        the_system_agrees(&environment, || show(&list));
        // Once after Stop and once after the window closed. A killed process cannot do it.
        for _ in 0..50 {
            if restarts.load(SeqCst) == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(restarts.load(SeqCst), 2, "idle times start again");

        // The desktop's own service restarts and has forgotten everything.
        let mut app = Second::start(&environment);
        app.say("run");
        wait_until(&|| show(&list), true, "before the desktop restarts");
        runtime.block_on(service.close()).unwrap();
        let fresh = List::default();
        let _service = runtime
            .block_on(desktop(&address, fresh.clone(), restarts))
            .unwrap();
        wait_until(&|| show(&fresh), true, "after the desktop restarted");
    }
}
