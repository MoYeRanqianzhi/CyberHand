//! Exercise the exact workflow fragment projected in the film.
//!
//! This module is compiled only into the isolated archive's unit-test
//! binary. The script runner handles the pipeline, await and return
//! values. A deterministic host replies to each request locally, without
//! starting an agent, contacting a provider or touching the desktop.

use super::*;

#[tokio::test]
async fn launch_film_exception_review() -> Result<()> {
    let program = include_str!("review.js");
    let reports: Value = serde_json::from_str(include_str!("launch-reports.json"))?;
    for language in ["zh", "en"] {
        let before = &reports[language]["before"]["issues"];
        let after = &reports[language]["after"]["issues"];
        assert_eq!(before.as_array().unwrap().len(), 1);
        assert_eq!(after, &json!([]));
        let expected = &before[0];
        assert_eq!(expected["width"], 390);
        assert_eq!(expected["route"], "signup");
        for (case, issues, requests) in [
            ("review", before, 2),
            ("clean", after, 0),
            ("failure", before, 1),
        ] {
            let args = json!({"issues":issues, "check":"CHECK ", "verify":"REVIEW "});
            let mut run = Script::with_workflows(program.to_owned(), args, vec![], 2)?;
            let mut seen = 0;
            let first = if case == "failure" {
                json!({"status":"failed","message":"No report"})
            } else {
                json!({"status":"done","message":expected.to_string()})
            };
            let second = json!({"status":"done","message":"Reviewed"});
            let value = loop {
                match run.next().await {
                    Event::Done(outcome) => break outcome?,
                    Event::Call(call) => {
                        let scope = call.scope.as_ref().expect("workflow-scoped operation");
                        let reply = if call.name == "close" {
                            assert!(scope.closed());
                            Value::Null
                        } else {
                            assert!(!scope.closed());
                            assert_eq!(call.name, "agent");
                            seen += 1;
                            let task = call.args["task"].as_str().unwrap();
                            match seen {
                                1 => {
                                    let input = task.strip_prefix("CHECK ").unwrap();
                                    assert_eq!(&serde_json::from_str::<Value>(input)?, expected);
                                    first.clone()
                                }
                                2 => {
                                    assert_eq!(task, format!("REVIEW {expected}"));
                                    second.clone()
                                }
                                _ => panic!("An extra request escaped the pipeline"),
                            }
                        };
                        assert!(call.reply.send(Ok(reply)).is_ok());
                    }
                }
            };
            assert_eq!(seen, requests);
            let expected_result = match case {
                "clean" => json!([]),
                "failure" => json!([first]),
                _ => json!([second]),
            };
            assert_eq!(value, expected_result);
            println!("Film test | {language} | {case} | {seen} fixture calls");
        }
    }
    Ok(())
}
