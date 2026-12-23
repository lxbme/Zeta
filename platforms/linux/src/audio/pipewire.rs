use serde_json::Value;
use std::{collections::BTreeMap, process::Stdio};
use tokio::{
    process::Command,
    time::{Duration, timeout},
};
use zeta_types::voice::{InputDevice, InputDevices};

const LIST_ERROR: &str = "无法获取输入设备，请重试";

pub(super) struct Snapshot {
    sources: Vec<(InputDevice, u64)>,
    default_id: Option<String>,
}

impl Snapshot {
    pub(super) fn contains(&self, serial: u64) -> bool {
        self.sources.iter().any(|(_, s)| *s == serial)
    }

    pub(super) fn into_devices(self) -> InputDevices {
        InputDevices {
            devices: self.sources.into_iter().map(|(device, _)| device).collect(),
            default_id: self.default_id,
        }
    }

    // Persist the node name, but pin each recording to this particular instance.
    // A numeric node name would otherwise be interpreted as somebody else's serial.
    pub(super) fn target(&self, id: &str) -> Result<u64, &'static str> {
        self.sources
            .iter()
            .find(|(device, _)| device.id == id)
            .map(|(_, serial)| *serial)
            .ok_or("所选麦克风未连接")
    }
}

pub(super) async fn snapshot() -> Result<Snapshot, &'static str> {
    let output = timeout(
        Duration::from_secs(2),
        Command::new("pw-dump")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| LIST_ERROR)?
    .map_err(|_| LIST_ERROR)?;
    if !output.status.success() {
        return Err(LIST_ERROR);
    }
    parse(&output.stdout)
}

fn parse(bytes: &[u8]) -> Result<Snapshot, &'static str> {
    let objects: Vec<Value> = serde_json::from_slice(bytes).map_err(|_| LIST_ERROR)?;
    let mut sources = BTreeMap::new();
    let mut default_id = None;
    for object in &objects {
        match object["type"].as_str() {
            Some("PipeWire:Interface:Metadata")
                if object["props"]["metadata.name"] == "default" =>
            {
                default_id = object["metadata"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|m| m["subject"] == 0 && m["key"] == "default.audio.source")
                    .and_then(|m| m["value"]["name"].as_str())
                    .map(str::to_owned);
            }
            Some("PipeWire:Interface:Node") => {
                let props = &object["info"]["props"];
                if !matches!(
                    props["media.class"].as_str(),
                    Some("Audio/Source" | "Audio/Source/Virtual")
                ) || props["media.category"] == "Monitor"
                {
                    continue;
                }
                let Some(id) = props["node.name"].as_str().filter(|id| !id.is_empty()) else {
                    continue;
                };
                let Some(serial) = props["object.serial"].as_u64().filter(|s| *s != 0) else {
                    continue;
                };
                let label = ["node.description", "node.nick"]
                    .into_iter()
                    .filter_map(|key| props[key].as_str())
                    .find(|s| !s.trim().is_empty())
                    .unwrap_or(id);
                // Neither list nor resolve an ambiguous persistent name.
                sources
                    .entry(id)
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some((
                        InputDevice {
                            id: id.into(),
                            label: label.into(),
                        },
                        serial,
                    )));
            }
            _ => {}
        }
    }
    Ok(Snapshot {
        sources: sources.into_values().flatten().collect(),
        default_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(class: &str, id: &str, serial: u64) -> serde_json::Value {
        json!({"type":"PipeWire:Interface:Node","info":{"props":{
            "node.name":id,"media.class":class,"object.serial":serial
        }}})
    }

    #[test]
    fn lists_only_capture_sources_and_reads_current_default() {
        let mut usb = node("Audio/Source", "usb-mic", 123);
        usb["info"]["props"]["node.description"] = json!("USB Mic");
        let mut monitor = node("Audio/Source", "monitor", 9);
        monitor["info"]["props"]["media.category"] = json!("Monitor");
        let graph = json!([
            node("Audio/Sink","speaker",5),
            node("Stream/Input/Audio","pw-record",6),
            monitor, usb, node("Audio/Source/Virtual","noise-filter",22),
            {"type":"PipeWire:Interface:Metadata","props":{"metadata.name":"default"},
             "metadata":[{"subject":0,"key":"default.configured.audio.source","value":{"name":"old"}},
                         {"subject":0,"key":"default.audio.source","value":{"name":"noise-filter"}}]}
        ]);
        let snapshot = parse(graph.to_string().as_bytes()).unwrap();
        assert_eq!(snapshot.target("usb-mic"), Ok(123));
        assert!(snapshot.target("speaker").is_err());
        assert!(snapshot.target("monitor").is_err());
        assert!(snapshot.target("123").is_err());
        let list = snapshot.into_devices();
        assert_eq!(list.default_id.as_deref(), Some("noise-filter"));
        assert_eq!(list.devices.len(), 2);
        assert!(
            list.devices
                .iter()
                .any(|d| d.id == "usb-mic" && d.label == "USB Mic")
        );
        assert!(
            list.devices
                .iter()
                .any(|d| d.id == "noise-filter" && d.label == "noise-filter")
        );
    }

    #[test]
    fn malformed_dump_is_not_an_empty_list_and_ambiguous_targets_fail_closed() {
        assert!(parse(b"{}").is_err());
        assert!(parse(b"[").is_err());
        let empty = parse(b"[]").unwrap().into_devices();
        assert!(empty.default_id.is_none() && empty.devices.is_empty());
        let graph = json!([
            node("Audio/Source", "same", 42),
            node("Audio/Source", "same", 43)
        ]);
        let snapshot = parse(graph.to_string().as_bytes()).unwrap();
        assert!(snapshot.target("same").is_err());
        assert!(snapshot.into_devices().devices.is_empty());
    }
}
