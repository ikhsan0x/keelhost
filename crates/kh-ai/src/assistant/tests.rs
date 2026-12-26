use std::sync::Mutex;

use kh_core::AppSlug;
use zeroize::Zeroizing;

use super::*;
use crate::provider::Completion;

const CANARY: &str = "canary-7f3a-value";

/// Plays back answers and keeps the requests.
struct Script {
    answers: Mutex<Vec<Value>>,
    seen: Mutex<Vec<String>>,
    tokens: Option<u64>,
}

impl Script {
    fn new(mut answers: Vec<Value>) -> Self {
        answers.reverse();
        Self {
            answers: Mutex::new(answers),
            seen: Mutex::new(Vec::new()),
            tokens: Some(100),
        }
    }

    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    fn sent(&self) -> String {
        self.seen.lock().unwrap().join("\n")
    }
}

impl ChatModel for Script {
    fn complete<'a>(
        &'a self,
        messages: &'a [Value],
        tools: &'a [Value],
        _max_tokens: u32,
    ) -> BoxFuture<'a, Result<Completion, ProviderError>> {
        Box::pin(async move {
            let request = json!({"messages": messages, "tools": tools}).to_string();
            self.seen.lock().unwrap().push(request);
            let next = self.answers.lock().unwrap().pop();
            match next {
                Some(message) => Ok(Completion {
                    message,
                    tokens: self.tokens,
                    cut_off: false,
                }),
                None => std::future::pending().await,
            }
        })
    }
}

struct Panel {
    left: Mutex<u64>,
    off: Mutex<bool>,
    reads: Mutex<Vec<ReadCall>>,
}

impl Panel {
    fn new() -> Self {
        Self {
            left: Mutex::new(1_000_000),
            off: Mutex::new(false),
            reads: Mutex::new(Vec::new()),
        }
    }
}

impl Toolbox for Panel {
    fn read<'a>(&'a self, call: ReadCall) -> BoxFuture<'a, Result<Value, String>> {
        self.reads.lock().unwrap().push(call);
        Box::pin(async {
            Ok(json!({"lines": [format!("DATABASE_URL is {CANARY}"), "from jo@example.com"]}))
        })
    }

    fn check(&self, steps: &[StepRequest]) -> Result<(), String> {
        match steps.iter().all(|s| s.app().as_str() == "blog") {
            true => Ok(()),
            false => Err("there is no such app".into()),
        }
    }

    fn tokens_left(&self) -> Result<u64, String> {
        if *self.off.lock().unwrap() {
            return Err("the AI is off".into());
        }
        Ok(*self.left.lock().unwrap())
    }

    fn spend(&self, tokens: u64) {
        let mut left = self.left.lock().unwrap();
        *left = left.saturating_sub(tokens);
    }
}

fn says(text: &str) -> Value {
    json!({"role": "assistant", "content": text})
}

fn calls(name: &str, args: &Value) -> Value {
    json!({"role": "assistant", "content": null, "refusal": null, "tool_calls": [{
        "id": "call_1", "type": "function", "extra": {"signature": "keep-me"},
        "function": {"name": name, "arguments": args.to_string()}
    }]})
}

fn scrubber() -> Scrubber {
    Scrubber::new([Zeroizing::new(CANARY.to_owned())])
}

async fn run(model: &Script, panel: &Panel, text: &str, logs: bool) -> Result<Answer, AskError> {
    let report = Report {
        findings: vec![],
        unexplained: vec![format!("alert that quotes {CANARY}")],
    };
    let q = Question {
        text,
        now: 1_800_000_000,
        app: Some("blog"),
        report: &report,
        share_logs: logs,
    };
    let budget = Budget {
        time: Duration::from_millis(300),
        ..Budget::default()
    };
    ask(model, panel, &scrubber(), &q, budget).await
}

#[tokio::test]
async fn reads_then_answers_without_leaking_a_secret() {
    let model = Script::new(vec![
        calls("app_logs", &json!({"app": "blog", "lines": 50})),
        says("  The database is down.\u{202e} "),
    ]);
    let panel = Panel::new();
    let question = format!("why is it down? my password is {CANARY}");
    let a = run(&model, &panel, &question, true).await.unwrap();
    assert_eq!(a.text, "The database is down.");
    assert_eq!(a.proposal, None);
    assert_eq!(panel.reads.lock().unwrap().len(), 1);
    let sent = model.sent();
    assert!(!sent.contains(CANARY), "{sent}");
    assert!(!sent.contains("jo@example.com"));
    assert!(sent.contains("[secret]"));
    // What a provider put in its message comes back to it unchanged.
    assert!(sent.contains("keep-me"));
    assert!(!sent.contains("refusal"));
    assert_eq!(*panel.left.lock().unwrap(), 1_000_000 - 200);
}

#[tokio::test]
async fn logs_stay_here_unless_shared() {
    let model = Script::new(vec![
        calls("app_logs", &json!({"app": "blog", "lines": 50})),
        says("I cannot see logs."),
    ]);
    let panel = Panel::new();
    run(&model, &panel, "why?", false).await.unwrap();
    assert!(panel.reads.lock().unwrap().is_empty());
    assert!(!model.seen.lock().unwrap()[0].contains("app_logs"));
}

#[tokio::test]
async fn a_plan_is_checked_and_a_wrong_one_can_be_corrected() {
    let plan = |app: &str| {
        calls(
            "propose_plan",
            &json!({"summary": "Restart it", "steps": [{"action": "restart", "app": app}]}),
        )
    };
    let model = Script::new(vec![plan("ghost"), plan("blog"), says("Restart it.")]);
    let a = run(&model, &Panel::new(), "fix it", false).await.unwrap();
    assert!(model.sent().contains("there is no such app"));
    assert_eq!(
        a.proposal.unwrap().steps,
        [StepRequest::Restart {
            app: AppSlug::parse("blog").unwrap()
        }]
    );
}

#[tokio::test]
async fn budgets_hold() {
    let read = || calls("server_overview", &json!({}));
    // Tool calls: told to stop after 20, cut off after that.
    let panel = Panel::new();
    let model = Script::new((0..40).map(|_| read()).collect());
    assert_eq!(
        run(&model, &panel, "?", false).await,
        Err(AskError::NoAnswer)
    );
    assert_eq!(panel.reads.lock().unwrap().len(), 20);
    assert_eq!(model.requests(), 22);

    // Tokens: not one request without room for it.
    let panel = Panel::new();
    *panel.left.lock().unwrap() = 1000;
    let model = Script::new(vec![says("x")]);
    assert_eq!(
        run(&model, &panel, "?", false).await,
        Err(AskError::OutOfTokens)
    );
    assert_eq!(model.requests(), 0);

    // Time: a request that hangs is charged by estimate.
    let panel = Panel::new();
    let model = Script::new(vec![]);
    assert_eq!(
        run(&model, &panel, "?", false).await,
        Err(AskError::OutOfTime)
    );
    assert!(*panel.left.lock().unwrap() < 1_000_000 - 4000);

    // Off: checked before each request.
    let panel = Panel::new();
    *panel.off.lock().unwrap() = true;
    let model = Script::new(vec![says("x")]);
    assert!(matches!(
        run(&model, &panel, "?", false).await,
        Err(AskError::Off(_))
    ));
    assert_eq!(model.requests(), 0);
}

#[tokio::test]
async fn an_empty_answer_is_an_error() {
    let model = Script::new(vec![json!({"content": null})]);
    assert_eq!(
        run(&model, &Panel::new(), "?", false).await,
        Err(AskError::NoAnswer)
    );
}
