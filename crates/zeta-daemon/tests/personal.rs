#![cfg(unix)]

use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::Command,
    time::{sleep, timeout},
};
use zeta_core::{InputMode, ZetaConfig, keysym};

struct Client(BufReader<UnixStream>);

impl Client {
    async fn send(&mut self, request: Value) -> Value {
        let line = format!("{request}\n");
        self.0.get_mut().write_all(line.as_bytes()).await.unwrap();
        let mut reply = String::new();
        self.0.read_line(&mut reply).await.unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_ne!(reply["op"], "error", "{reply}");
        reply
    }

    async fn personal(&mut self, command: Value) -> Value {
        self.send(json!({"op":"personal","command":command})).await
    }

    async fn type_and_press(&mut self, session: &str, raw: &str, key: u32) -> Value {
        self.send(json!({"op":"reset","session_id":session})).await;
        for (i, ch) in raw.bytes().enumerate() {
            self.send(json!({"op":"key_event","session_id":session,"keyval":ch,
                "surrounding_before":&raw[..i],"learning_receipts":true}))
                .await;
        }
        self.send(json!({"op":"key_event","session_id":session,"keyval":key,
            "surrounding_before":raw,"learning_receipts":true}))
            .await
    }
}

#[tokio::test]
async fn shared_dictionary_and_shortcut_work_without_rime_or_automatic_learning() {
    timeout(Duration::from_secs(15), async {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let config = root.join("config.toml");
        let socket = root.join("ime.sock");
        let mut cfg = ZetaConfig::default();
        cfg.llm.active_profile = "disabled".into();
        cfg.llm.semantic_verifier.enabled = false;
        cfg.general.input_mode = InputMode::StreamReplace;
        cfg.general.rime_manual_learning = false;
        cfg.save_to(&config).unwrap();
        let mut daemon = Command::new(env!("CARGO_BIN_EXE_zeta-daemon"))
            .env_clear()
            .env("HOME", root)
            .env("XDG_DATA_HOME", root)
            .arg("--mock-pinyin")
            .arg("--config")
            .arg(config)
            .arg("--socket")
            .arg(&socket)
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        while !socket.exists() {
            assert!(daemon.try_wait().unwrap().is_none());
            sleep(Duration::from_millis(10)).await;
        }
        let mut client = Client(BufReader::new(UnixStream::connect(&socket).await.unwrap()));
        let page = client.type_and_press("picker", "wo", keysym::TAB).await;
        let offer = &page["collection"];
        assert_eq!(offer["key"]["text"], "我", "{page}");
        let mut save = json!({"op":"collect_candidate","session_id":"picker",
            "token":offer["token"],"key":offer["key"]});
        client
            .send(json!({"op":"reset","session_id":"picker"}))
            .await;
        assert_eq!(client.send(save.clone()).await["result"], "stale");

        let page = client.type_and_press("picker", "wo", keysym::TAB).await;
        save["token"] = page["collection"]["token"].clone();
        save["key"]["reading"] = json!(["zzz"]);
        assert_eq!(client.send(save.clone()).await["result"], "invalid");
        save["key"] = page["collection"]["key"].clone();
        let reply = client.send(save.clone()).await;
        assert!(
            matches!(reply["result"].as_str(), Some("saved" | "pending")),
            "{reply}"
        );
        assert_eq!(client.send(save).await["result"], "stale");

        let word = json!({"lang":"chinese","reading":["lin","yu","mo"],"text":"林钰墨"});
        let collect = json!({"action":"collect","key":word});
        let reply = client.personal(collect.clone()).await;
        assert_eq!(reply["result"], "saved");
        assert_eq!(reply["status"]["tab_enabled"], false);
        assert_eq!(client.personal(collect).await["result"], "already_retained");
        let picker = client.type_and_press("other", "linyumo", keysym::TAB).await;
        assert_eq!(picker["collection"]["key"], word, "{picker}");
        let selected = client
            .send(json!({"op":"key_event","session_id":"other",
            "keyval":keysym::SPACE,"surrounding_before":"linyumo","learning_receipts":true}))
            .await;
        assert_eq!(selected["action"]["text"], "林钰墨");
        let reply = client
            .type_and_press("other", "linyumo", keysym::SPACE)
            .await;
        assert_eq!(reply["action"]["text"], "林钰墨", "{reply}");
        let page = client.personal(json!({"action":"list","limit":1})).await;
        assert!(page["next"].is_string(), "{page}");
        let next = json!({"action":"list","limit":1,"cursor":page["next"]});
        let last = client.personal(next.clone()).await;
        assert_ne!(page["entries"][0]["key"], last["entries"][0]["key"]);
        assert_eq!(last["next"], Value::Null);
        assert_eq!(
            client.personal(json!({"action":"forget","key":word})).await["result"],
            "saved"
        );
        assert_eq!(client.personal(next).await["result"], "stale");
        let reply = client
            .type_and_press("other", "linyumo", keysym::SPACE)
            .await;
        assert_ne!(reply["action"]["text"], "林钰墨");

        let page = client.type_and_press("picker", "wo", keysym::TAB).await;
        assert_eq!(
            client.personal(json!({"action":"clear"})).await["result"],
            "saved"
        );
        let saved = client
            .send(json!({"op":"collect_candidate","session_id":"picker",
            "token":page["collection"]["token"],"key":page["collection"]["key"]}))
            .await;
        assert_eq!(saved["result"], "stale");
        assert_eq!(
            client.personal(json!({"action":"list"})).await["entries"],
            json!([])
        );
        daemon.kill().await.unwrap();
    })
    .await
    .unwrap();
}
