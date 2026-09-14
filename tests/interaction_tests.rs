use pada::agent::interaction::{
    InteractiveCommand, command_suggestion, hint_number, matching_commands, parse_command,
};
use pada::models::HintLevel;

#[test]
fn parses_friendly_and_backslash_commands() {
    assert_eq!(parse_command("next"), InteractiveCommand::Next);
    assert_eq!(parse_command("\\next"), InteractiveCommand::Next);
    assert_eq!(parse_command("hint 4"), InteractiveCommand::Hint(Some(4)));
    assert_eq!(
        parse_command("save session.json"),
        InteractiveCommand::Save(Some("session.json".into()))
    );
    assert_eq!(parse_command("progress"), InteractiveCommand::Progress);
    assert_eq!(parse_command("config"), InteractiveCommand::Config);
    assert_eq!(
        parse_command("effort xhigh"),
        InteractiveCommand::Effort(Some("xhigh".into()))
    );
    assert_eq!(parse_command("effort"), InteractiveCommand::Effort(None));
    assert_eq!(
        parse_command("test cases.json"),
        InteractiveCommand::Tests(Some("cases.json".into()))
    );
    assert_eq!(
        parse_command("tests cases.json"),
        InteractiveCommand::Tests(Some("cases.json".into()))
    );
    assert_eq!(parse_command("test"), InteractiveCommand::Tests(None));
    assert_eq!(parse_command("case"), InteractiveCommand::Case);
    assert_eq!(parse_command("懂了"), InteractiveCommand::Feedback(true));
    assert_eq!(parse_command("/next"), InteractiveCommand::Next);
    assert_eq!(parse_command("/status"), InteractiveCommand::Status);
    assert_eq!(parse_command("/model"), InteractiveCommand::Config);
    assert_eq!(
        parse_command("/understood"),
        InteractiveCommand::Feedback(true)
    );
    assert_eq!(
        parse_command("/notyet"),
        InteractiveCommand::Feedback(false)
    );
    assert_eq!(parse_command("/"), InteractiveCommand::Help);
}

#[test]
fn parses_ask_command_with_optional_question() {
    assert_eq!(parse_command("ask"), InteractiveCommand::Ask(None));
    assert_eq!(parse_command("\\ask"), InteractiveCommand::Ask(None));
    assert_eq!(parse_command("/ask"), InteractiveCommand::Ask(None));
    assert_eq!(parse_command("  ask  "), InteractiveCommand::Ask(None));
    assert_eq!(
        parse_command("ask 为什么这里不能借用？"),
        InteractiveCommand::Ask(Some("为什么这里不能借用？".into()))
    );
    assert_eq!(
        parse_command("\\ask E0382 是什么意思"),
        InteractiveCommand::Ask(Some("E0382 是什么意思".into()))
    );
    assert_eq!(
        parse_command("为什么这里不能借用？"),
        InteractiveCommand::Ask(Some("为什么这里不能借用？".into()))
    );
    assert_eq!(
        parse_command("/unknown"),
        InteractiveCommand::Prompt("/unknown".into())
    );
}

#[test]
fn hint_levels_have_stable_numbers() {
    assert_eq!(hint_number(HintLevel::Category), 1);
    assert_eq!(hint_number(HintLevel::Solution), 5);
}

#[test]
fn command_typos_are_not_treated_as_questions() {
    assert_eq!(
        parse_command("eixt"),
        InteractiveCommand::Prompt("eixt".into())
    );
    assert_eq!(command_suggestion("eixt"), Some("/exit"));
    assert_eq!(command_suggestion("hlep"), Some("/help"));
    assert_eq!(command_suggestion("你好，为什么不能借用？"), None);
    assert_eq!(
        parse_command("你好，为什么不能借用？"),
        InteractiveCommand::Ask(Some("你好，为什么不能借用？".into()))
    );
}

#[test]
fn slash_command_candidates_filter_as_the_user_types() {
    let all = matching_commands("/");
    assert!(all.len() > 10);
    assert!(all.iter().any(|command| command.name == "/exit"));
    assert!(all.iter().any(|command| command.name == "/config"));

    let hints = matching_commands("/hi");
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].name, "/hint");
    assert!(hints[0].description.contains("提示等级"));

    let status = matching_commands("/st");
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].name, "/status");
    let config = matching_commands("/conf");
    assert_eq!(config.len(), 1);
    assert_eq!(config[0].name, "/config");
    assert!(matching_commands("/hint 3").is_empty());
    assert!(matching_commands("普通问题").is_empty());
}
