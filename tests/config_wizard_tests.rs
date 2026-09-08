use pada::config::model::{Config, ModelConfig, ReasoningProtocol};
use pada::config::wizard::{
    WizardOutcome, WizardResult, run_config_wizard, run_config_wizard_for_profile,
};
use std::io::Cursor;

fn activated(outcome: WizardOutcome) -> WizardResult {
    match outcome {
        WizardOutcome::Activated(result) => result,
        WizardOutcome::Deleted { .. } => panic!("预期配置被启用"),
    }
}

#[test]
fn wizard_creates_and_activates_a_profile() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("nested/config.toml");
    let input = b"1\n2\nmy-local\nhttp://localhost:11434\n\nllama3\n\ny\n\n\ny\n";
    let mut reader = Cursor::new(input);
    let mut output = Vec::new();

    let result = activated(
        run_config_wizard(&mut reader, &mut output, &path)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(result.profile_name, "my-local");
    assert_eq!(result.model.model_name, "llama3");
    assert_eq!(
        result.model.endpoint,
        "http://localhost:11434/v1/chat/completions"
    );
    assert!(result.model.reasoning);
    assert!(path.exists());

    let saved = Config::load(&path).unwrap();
    assert_eq!(saved.active_profile, "my-local");
    assert_eq!(saved.active().unwrap().model_name, "llama3");
    let rendered = String::from_utf8(output).unwrap();
    assert!(rendered.contains("PADA 模型配置向导"));
    assert!(rendered.contains("配置已保存并启用"));
    assert!(rendered.contains("可能增加等待时间和 Token 费用"));
    assert_eq!(result.model.reasoning_protocol, ReasoningProtocol::Ollama);
}

#[test]
fn wizard_defaults_reasoning_off_and_allows_custom_protocol() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let input =
        b"1\n3\nqwen\nhttps://proxy.example/v1\n\nqwen3\n\n\ninvalid\nenable_thinking\n\n\n\n";
    let mut output = Vec::new();
    let result = activated(
        run_config_wizard(&mut Cursor::new(input), &mut output, &path)
            .unwrap()
            .unwrap(),
    );
    assert!(!result.model.reasoning);
    assert_eq!(
        result.model.reasoning_protocol,
        ReasoningProtocol::EnableThinking
    );
    assert_eq!(
        Config::load(&path).unwrap().active().unwrap(),
        &result.model
    );
    let rendered = String::from_utf8(output).unwrap();
    assert!(rendered.contains("Reasoning 默认关闭"));
    assert!(rendered.contains("请输入上述协议名称"));
    assert!(rendered.contains("显式请求关闭"));
}

#[test]
fn wizard_switches_an_existing_profile_without_reentering_fields() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let config = Config::default_template();
    config.save(&path).unwrap();
    let profiles = config.profile_names();
    let target_index = profiles.iter().position(|name| name == "deepseek").unwrap() + 2;
    let mut reader = Cursor::new(format!("{target_index}\n"));
    let mut output = Vec::new();

    let result = activated(
        run_config_wizard(&mut reader, &mut output, &path)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(result.profile_name, "deepseek");
    assert_eq!(Config::load(&path).unwrap().active_profile, "deepseek");
}

#[test]
fn wizard_uses_the_session_profile_as_current_without_saving_on_cancel() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    Config::default_template().save(&path).unwrap();
    let mut output = Vec::new();

    assert!(
        run_config_wizard_for_profile(
            &mut Cursor::new(b"0\n"),
            &mut output,
            &path,
            Some("deepseek"),
        )
        .unwrap()
        .is_none()
    );

    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("编辑当前 profile（deepseek）")
    );
    assert_eq!(Config::load(&path).unwrap().active_profile, "local");
}

#[test]
fn wizard_edits_the_active_profile_and_its_output_limits() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let mut config = Config::new();
    let mut model = ModelConfig::local("old-model", 8192);
    model.api_key = "secret-key".into();
    config.set_profile("current", model);
    config.active_profile = "current".into();
    config.save(&path).unwrap();
    let input = b"3\n\n\nnew-model\n16384\n\n\n4096\n5000\n6000\n12000\n16000\n\n\n\n";
    let mut output = Vec::new();

    let result = activated(
        run_config_wizard(&mut Cursor::new(input), &mut output, &path)
            .unwrap()
            .unwrap(),
    );

    assert_eq!(result.profile_name, "current");
    assert_eq!(result.model.model_name, "new-model");
    assert_eq!(result.model.context_length, 16384);
    assert_eq!(result.model.api_key, "secret-key");
    assert_eq!(result.model.output_limits.mapping, 4096);
    assert_eq!(result.model.output_limits.concept, 5000);
    assert_eq!(result.model.output_limits.direction, 6000);
    assert_eq!(result.model.output_limits.solution, 12000);
    assert_eq!(result.model.output_limits.test_generation, 16000);
    assert_eq!(
        Config::load(&path).unwrap().active().unwrap(),
        &result.model
    );
    let rendered = String::from_utf8(output).unwrap();
    assert!(rendered.contains("编辑当前 profile（current）"));
    assert!(rendered.contains("当前 profile 已更新并启用"));
    assert!(!rendered.contains("secret-key"));
}

#[test]
fn wizard_deletes_active_profile_and_selects_a_remaining_profile() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    Config::default_template().save(&path).unwrap();
    let mut output = Vec::new();

    let outcome = run_config_wizard(&mut Cursor::new(b"5\n2\ny\n"), &mut output, &path)
        .unwrap()
        .unwrap();

    match outcome {
        WizardOutcome::Deleted {
            profile_name,
            active,
        } => {
            assert_eq!(profile_name, "local");
            assert_eq!(active.unwrap().profile_name, "deepseek");
        }
        WizardOutcome::Activated(_) => panic!("预期删除 profile"),
    }
    let saved = Config::load(&path).unwrap();
    assert!(!saved.profiles.contains_key("local"));
    assert_eq!(saved.active_profile, "deepseek");
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("已删除 profile「local」")
    );
}

#[test]
fn wizard_can_delete_the_last_profile_and_leave_model_unconfigured() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let mut config = Config::new();
    config.set_profile(
        "only",
        pada::config::model::ModelConfig::local("mock", 8192),
    );
    config.active_profile = "only".into();
    config.save(&path).unwrap();

    let outcome = run_config_wizard(&mut Cursor::new(b"4\n1\ny\n"), &mut Vec::new(), &path)
        .unwrap()
        .unwrap();

    assert!(matches!(
        outcome,
        WizardOutcome::Deleted {
            profile_name,
            active: None,
        } if profile_name == "only"
    ));
    let saved = Config::load(&path).unwrap();
    assert!(saved.profiles.is_empty());
    assert!(saved.active_profile.is_empty());
}

#[test]
fn wizard_can_be_cancelled_without_creating_a_file() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    let mut reader = Cursor::new(b"0\n");
    let mut output = Vec::new();
    assert!(
        run_config_wizard(&mut reader, &mut output, &path)
            .unwrap()
            .is_none()
    );
    assert!(!path.exists());
}
