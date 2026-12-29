//! The console kernel — [`Command`] and [`Console`].

use std::sync::Arc;

use std::panic::AssertUnwindSafe;

use futures_util::FutureExt as _;
use rainier_container::Application;
use rainier_events::report::{self, CommandFailed};
use rainier_events::{Dispatcher, Exception, Reporter, UnitKind};
use rainier_support::Result;

use crate::arguments::Arguments;

/// Exit codes, following the shell convention.
pub mod exit {
    /// Everything worked.
    pub const SUCCESS: i32 = 0;
    /// The command ran and reported a failure.
    pub const FAILURE: i32 = 1;
    /// The command line was wrong — an unknown command, a missing argument.
    pub const USAGE: i32 = 2;
}

/// A console command.
///
/// ```
/// use rainier_console::{Arguments, Command};
/// use rainier_container::Application;
/// use rainier_support::Result;
///
/// struct Greet;
///
/// #[async_trait::async_trait]
/// impl Command for Greet {
///     fn name(&self) -> &str { "greet" }
///     fn description(&self) -> &str { "Say hello" }
///
///     async fn handle(&self, args: &Arguments, _app: &Application) -> Result<i32> {
///         println!("Hello, {}", args.argument(0).unwrap_or("world"));
///         Ok(0)
///     }
/// }
/// ```
#[async_trait::async_trait]
pub trait Command: Send + Sync + 'static {
    /// The name it is invoked by — `route:list`.
    fn name(&self) -> &str;

    /// A one-line summary, shown in the command list.
    fn description(&self) -> &str {
        ""
    }

    /// Longer help, shown for `<command> --help`.
    fn help(&self) -> Option<&str> {
        None
    }

    /// Run it, returning an exit code.
    async fn handle(&self, args: &Arguments, app: &Application) -> Result<i32>;
}

/// The console kernel: a registry of commands and the dispatcher for them.
pub struct Console {
    name: String,
    commands: Vec<Arc<dyn Command>>,
}

impl Console {
    /// A console named `name`, as shown in its usage line.
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), commands: Vec::new() }
    }

    /// Register a command.
    #[must_use]
    pub fn register(mut self, command: impl Command) -> Self {
        self.commands.push(Arc::new(command));
        self
    }

    /// Register an already-shared command.
    #[must_use]
    pub fn register_arc(mut self, command: Arc<dyn Command>) -> Self {
        self.commands.push(command);
        self
    }

    /// Every registered command, sorted by name.
    #[must_use]
    pub fn commands(&self) -> Vec<Arc<dyn Command>> {
        let mut commands = self.commands.clone();
        commands.sort_by(|a, b| a.name().cmp(b.name()));
        commands
    }

    /// Look a command up by name.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<Arc<dyn Command>> {
        self.commands.iter().find(|command| command.name() == name).cloned()
    }

    /// Run the command named in `args`, returning its exit code.
    ///
    /// Never propagates: a console's job is to report and exit with a code,
    /// so an error becomes a message on stderr and [`exit::FAILURE`].
    ///
    /// A command's `Err` is also reported as a [`CommandFailed`], and so is a
    /// panic — which is then resumed, so a panicking command still ends the
    /// way it always did. It goes through the application's bound
    /// [`Reporter`], or the process-wide one when none is bound, and nowhere
    /// when there is neither. A non-zero `Ok` is the command's own answer and
    /// is not reported.
    pub async fn run(&self, app: &Application, args: Arguments) -> i32 {
        if args.is_empty() {
            println!("{}", self.usage());
            return exit::SUCCESS;
        }

        if args.command() == "list" {
            println!("{}", self.usage());
            return exit::SUCCESS;
        }

        if args.command() == "help" {
            return if let Some(name) = args.argument(0) {
                self.print_help(name)
            } else {
                println!("{}", self.usage());
                exit::SUCCESS
            };
        }

        let Some(command) = self.find(args.command()) else {
            eprintln!("Command `{}` is not defined.", args.command());
            if let Some(suggestion) = self.closest(args.command()) {
                eprintln!("Did you mean `{suggestion}`?");
            }
            eprintln!("\nRun `{} list` to see what is available.", self.name);
            return exit::USAGE;
        };

        if args.flag("help") || args.flag("h") {
            return self.print_help(command.name());
        }

        // The command is a unit of work: what it publishes — and what the
        // jobs and tasks a `queue:work` or `schedule:work` runs publish about
        // themselves, each in a unit of its own — names it.
        let events = app.resolve::<Dispatcher>().ok();
        match crate::events::open_unit(events.as_ref(), UnitKind::Command, command.name()) {
            Some(unit) => unit.scope(self.run_command(app, &command, &args)).await,
            None => self.run_command(app, &command, &args).await,
        }
    }

    /// Run `command`, inside its unit of work.
    async fn run_command(
        &self,
        app: &Application,
        command: &Arc<dyn Command>,
        args: &Arguments,
    ) -> i32 {
        let started = std::time::Instant::now();

        // The command's name and its exit code — not its arguments, which is
        // where a console takes a password, a token or a customer's email.
        #[cfg(feature = "telemetry")]
        let span = rainier_support::span!(
            "console.command",
            otel.name = %format!("command {}", command.name()),
            rainier.command.name = command.name(),
            process.exit.code = tracing::field::Empty,
        );
        let handled = command.handle(args, app);
        #[cfg(feature = "telemetry")]
        let handled = tracing::Instrument::instrument(handled, span.clone());

        // A panic is caught only long enough to report it, then resumed: a
        // command that panics still exits the way it always did, and the
        // operator's error tracker hears about it first.
        let handled = match AssertUnwindSafe(handled).catch_unwind().await {
            Ok(handled) => handled,
            Err(payload) => {
                // Taken unconditionally, so a stack the hook recorded cannot
                // be attached to some later, unrelated panic on this thread.
                let backtrace = rainier_support::panic_backtrace::take_panic_backtrace()
                    .map(|backtrace| backtrace.to_string());
                let exception = Exception::panic(panic_message(payload.as_ref()), backtrace);
                report_failure(app, CommandFailed::new(exception, command.name())).await;
                publish_ran(command.name(), None, Some("panic"), started);
                std::panic::resume_unwind(payload);
            }
        };

        match &handled {
            Ok(code) => publish_ran(command.name(), Some(*code), None, started),
            Err(error) => {
                publish_ran(
                    command.name(),
                    Some(exit::FAILURE),
                    Some(error.kind().name()),
                    started,
                );
            }
        }

        #[cfg(feature = "telemetry")]
        match &handled {
            Ok(code) => {
                span.record("process.exit.code", *code);
            }
            Err(error) => {
                span.record("process.exit.code", exit::FAILURE);
                rainier_support::telemetry::record_error(&span, error);
            }
        }

        match handled {
            Ok(code) => code,
            Err(e) => {
                eprintln!("{}: {e}", command.name());
                // A non-zero `Ok` is the command's own answer, not a failure
                // to report; an `Err` is.
                report_failure(app, CommandFailed::new(e, command.name())).await;
                exit::FAILURE
            }
        }
    }

    /// Parse `argv` (without the program name) and run it.
    pub async fn run_argv<I, S>(&self, app: &Application, argv: I) -> i32
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.run(app, Arguments::parse(argv)).await
    }

    /// Parse the process's own arguments and run.
    pub async fn run_from_env(&self, app: &Application) -> i32 {
        self.run_argv(app, std::env::args().skip(1)).await
    }

    /// The usage text: a header and the command list, aligned.
    #[must_use]
    pub fn usage(&self) -> String {
        use std::fmt::Write as _;

        let mut out = String::new();
        let _ = writeln!(out, "{}\n", self.name);
        let _ = writeln!(out, "Usage:\n  {} <command> [options]\n", self.name);

        if self.commands.is_empty() {
            let _ = writeln!(out, "No commands are registered.");
            return out;
        }

        let width = self.commands.iter().map(|c| c.name().len()).max().unwrap_or(0);
        let _ = writeln!(out, "Available commands:");
        for command in self.commands() {
            let _ = writeln!(
                out,
                "  {:width$}  {}",
                command.name(),
                command.description(),
                width = width
            );
        }
        out
    }

    fn print_help(&self, name: &str) -> i32 {
        let Some(command) = self.find(name) else {
            eprintln!("Command `{name}` is not defined.");
            return exit::USAGE;
        };

        println!("{}\n", command.name());
        if !command.description().is_empty() {
            println!("{}\n", command.description());
        }
        match command.help() {
            Some(help) => println!("{help}"),
            None => println!("Usage:\n  {} {name} [options]", self.name),
        }
        exit::SUCCESS
    }

    /// The registered command closest to `name`, for a "did you mean?".
    ///
    /// Prefix and substring matching rather than an edit distance: a console
    /// with namespaced commands (`queue:work`, `queue:retry`) makes a typo in
    /// the namespace far more likely than a transposition, and `queue:` should
    /// suggest something.
    fn closest(&self, name: &str) -> Option<String> {
        let lower = name.to_lowercase();

        self.commands()
            .iter()
            .map(|command| command.name().to_string())
            .filter(|candidate| {
                let candidate = candidate.to_lowercase();
                candidate.starts_with(&lower)
                    || lower.starts_with(&candidate)
                    || candidate.contains(&lower)
                    || lower.contains(&candidate)
            })
            .min_by_key(std::string::String::len)
    }
}

/// Publish the command's [`CommandRan`](crate::events::CommandRan), inside
/// its unit — built only when somebody listens.
fn publish_ran(
    name: &str,
    exit_code: Option<i32>,
    error: Option<&'static str>,
    started: std::time::Instant,
) {
    rainier_events::activity::publish_activity_with(|| crate::events::CommandRan {
        name: name.to_string(),
        exit_code,
        error,
        duration: started.elapsed(),
    });
}

/// Report a command's failure through the application's bound [`Reporter`],
/// or the process-wide one when the application has none.
async fn report_failure(app: &Application, failure: CommandFailed) {
    match app.resolve::<Reporter>() {
        Ok(reporter) => {
            reporter.report(failure).await;
        }
        Err(_) => {
            report::report(failure).await;
        }
    }
}

/// The message a `panic!` carried, when it carried a string.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&'static str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "a command panicked with a non-string payload".to_string()
    }
}

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Console")
            .field("name", &self.name)
            .field(
                "commands",
                &self.commands().iter().map(|c| c.name().to_string()).collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rainier_support::Error;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    static RAN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static CALLS: AtomicUsize = AtomicUsize::new(0);

    struct Greet;

    #[async_trait::async_trait]
    impl Command for Greet {
        fn name(&self) -> &str {
            "greet"
        }
        fn description(&self) -> &str {
            "Say hello"
        }
        async fn handle(&self, args: &Arguments, _: &Application) -> Result<i32> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            RAN.lock().unwrap().push(args.argument(0).unwrap_or("world").to_string());
            Ok(exit::SUCCESS)
        }
    }

    struct Failing;

    #[async_trait::async_trait]
    impl Command for Failing {
        fn name(&self) -> &str {
            "queue:work"
        }
        fn description(&self) -> &str {
            "Process queued jobs"
        }
        async fn handle(&self, _: &Arguments, _: &Application) -> Result<i32> {
            Err(Error::internal("the queue is unreachable"))
        }
    }

    struct NonZero;

    #[async_trait::async_trait]
    impl Command for NonZero {
        fn name(&self) -> &str {
            "check"
        }
        async fn handle(&self, _: &Arguments, _: &Application) -> Result<i32> {
            Ok(3)
        }
    }

    #[cfg(feature = "telemetry")]
    #[tokio::test]
    async fn a_command_is_a_span_with_its_exit_code_and_not_its_arguments() {
        use rainier_support::telemetry::testing::Recorder;

        let recorder = Recorder::new();
        let _guard = recorder.install();
        console().run_argv(&app(), ["check", "--password=hunter2"]).await;
        console().run_argv(&app(), ["queue:work"]).await;

        let spans = recorder.named("console.command");
        assert_eq!(spans[0].field("rainier.command.name"), Some("check"));
        assert_eq!(spans[0].field("process.exit.code"), Some("3"));
        assert_eq!(spans[1].field("otel.status_code"), Some("ERROR"));
        assert!(!recorder.everything().contains("hunter2"));
    }

    fn console() -> Console {
        Console::new("rainier").register(Greet).register(Failing).register(NonZero)
    }

    fn app() -> Application {
        Application::new(".")
    }

    async fn run(line: &str) -> i32 {
        console().run_argv(&app(), line.split_whitespace()).await
    }

    #[tokio::test]
    async fn runs_a_registered_command() {
        RAN.lock().unwrap().clear();
        assert_eq!(run("greet Ada").await, exit::SUCCESS);
        assert_eq!(*RAN.lock().unwrap(), vec!["Ada"]);
    }

    #[tokio::test]
    async fn a_commands_exit_code_is_returned() {
        assert_eq!(run("check").await, 3);
    }

    #[tokio::test]
    async fn an_erroring_command_reports_a_failure_rather_than_propagating() {
        // A console's contract is a message and an exit code, not a `Result`.
        assert_eq!(run("queue:work").await, exit::FAILURE);
    }

    #[tokio::test]
    async fn an_unknown_command_is_a_usage_error() {
        assert_eq!(run("nonsense").await, exit::USAGE);
    }

    #[tokio::test]
    async fn no_command_prints_the_list() {
        assert_eq!(console().run_argv(&app(), Vec::<String>::new()).await, exit::SUCCESS);
        assert_eq!(run("list").await, exit::SUCCESS);
    }

    #[tokio::test]
    async fn help_is_available_for_a_command() {
        assert_eq!(run("help greet").await, exit::SUCCESS);
        assert_eq!(run("help nonsense").await, exit::USAGE);
        assert_eq!(run("help").await, exit::SUCCESS);
    }

    #[tokio::test]
    async fn a_help_flag_shows_help_instead_of_running() {
        // Its own counter and its own command, because `CALLS` is process-wide
        // and every other test that runs `greet` increments it. Reading it
        // before and after only proves this command did not run when nothing
        // else runs concurrently — and the test harness runs these in parallel,
        // so the assertion failed whenever another test's increment landed
        // between the two reads. Passing under `--test-threads=1` and failing
        // otherwise is the tell.
        static SOLO_CALLS: AtomicUsize = AtomicUsize::new(0);

        struct Solo;

        #[async_trait::async_trait]
        impl Command for Solo {
            fn name(&self) -> &str {
                "solo"
            }
            fn description(&self) -> &str {
                "Only this test runs it"
            }
            async fn handle(&self, _: &Arguments, _: &Application) -> Result<i32> {
                SOLO_CALLS.fetch_add(1, Ordering::SeqCst);
                Ok(exit::SUCCESS)
            }
        }

        let console = Console::new("rainier").register(Solo);

        assert_eq!(console.run_argv(&app(), ["solo", "--help"]).await, exit::SUCCESS);
        assert_eq!(SOLO_CALLS.load(Ordering::SeqCst), 0, "the command must not have run");

        // The other half of the claim: without the flag it does run, so the
        // assertion above is about `--help` and not about a command that never
        // runs at all.
        assert_eq!(console.run_argv(&app(), ["solo"]).await, exit::SUCCESS);
        assert_eq!(SOLO_CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_usage_text_lists_every_command_aligned() {
        let usage = console().usage();

        assert!(usage.contains("Available commands:"), "{usage}");
        assert!(usage.contains("greet"), "{usage}");
        assert!(usage.contains("Say hello"), "{usage}");
        assert!(usage.contains("queue:work"), "{usage}");
        // Sorted, so the list is stable between runs.
        assert!(
            usage.find("check").unwrap() < usage.find("greet").unwrap(),
            "commands should be sorted: {usage}"
        );
    }

    #[test]
    fn an_empty_console_says_so() {
        assert!(Console::new("rainier").usage().contains("No commands"));
    }

    #[test]
    fn a_near_miss_is_suggested() {
        let console = console();
        assert_eq!(console.closest("greet2").as_deref(), Some("greet"));
        assert_eq!(console.closest("gree").as_deref(), Some("greet"));
        // The namespace case: a typo in `queue:` should still find something.
        assert_eq!(console.closest("queue").as_deref(), Some("queue:work"));
        assert_eq!(console.closest("zzz"), None);
    }

    #[tokio::test]
    async fn a_command_runs_in_its_unit_and_publishes_command_ran_then_unit_completed() {
        use rainier_events::{Activity, Context, Dispatcher, UnitCompleted, UnitKind};

        let app = app();
        app.instance(Dispatcher::new());
        let events = app.resolve::<Dispatcher>().unwrap();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let (a, b) = (Arc::clone(&seen), Arc::clone(&seen));
        events
            .subscriber("test")
            .on(move |ran: &crate::CommandRan, cx: &Context| {
                let unit = cx.unit().expect("published inside the command's unit");
                assert_eq!(unit.kind(), UnitKind::Command);
                assert_eq!(unit.name(), Some(ran.name.as_str()));
                let fields = ran.collect_fields();
                a.lock().unwrap().push(format!(
                    "ran {} {} {}",
                    fields.text("rainier.command.name").unwrap_or("?"),
                    fields.get("process.exit.code").map_or_default(rainier_events::Value::render),
                    fields.text("error.type").unwrap_or("-"),
                ));
                Ok(())
            })
            .on(move |done: &UnitCompleted, _| {
                b.lock()
                    .unwrap()
                    .push(format!("completed {}", done.name.as_deref().unwrap_or("?")));
                Ok(())
            })
            .start();

        assert_eq!(console().run_argv(&app, ["check"]).await, 3);
        assert_eq!(console().run_argv(&app, ["queue:work"]).await, exit::FAILURE);
        assert!(Context::current_unit().is_none());

        for _ in 0..2000 {
            events.settled().await;
            if seen.lock().unwrap().len() >= 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        let seen = seen.lock().unwrap().clone();
        let at = |line: &str| {
            seen.iter().position(|s| s == line).unwrap_or_else(|| panic!("{line}: {seen:?}"))
        };
        assert_eq!(seen.len(), 4, "{seen:?}");
        // Each unit completes after its own CommandRan was delivered.
        assert!(at("ran check 3 -") < at("completed check"));
        assert!(at("ran queue:work 1 internal") < at("completed queue:work"));
    }

    #[tokio::test]
    async fn with_nobody_listening_no_command_ran_is_built() {
        use rainier_events::Dispatcher;

        let app = app();
        app.instance(Dispatcher::fake());
        assert_eq!(console().run_argv(&app, ["check"]).await, 3);
        let events = app.resolve::<Dispatcher>().unwrap();
        // The fake records what was published: exactly one.
        events.assert_dispatched_times::<crate::CommandRan>(1);

        let quiet = Dispatcher::new();
        assert!(!quiet.has_activity_subscribers::<crate::CommandRan>());
    }

    #[test]
    fn commands_can_be_looked_up() {
        let console = console();
        assert!(console.find("greet").is_some());
        assert!(console.find("nope").is_none());
        assert_eq!(console.commands().len(), 3);
    }
}
