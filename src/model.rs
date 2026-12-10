//! Typed views of the phpIPAM objects the CLI uses.
//!
//! phpIPAM is loose about types. Since PHP 8.1 most ids come back as JSON numbers, but some
//! fields (such as `mask`) stay strings, servers with `api_stringify_results` send every value
//! as a string, and "no value" can be `null`, `""` or `0`. The deserializers here accept all of
//! those, so the rest of the code can work with plain Rust types.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// phpIPAM row id. `0` and missing both mean "none" in phpIPAM, so both become `None`.
pub type Id = u64;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    #[serde(deserialize_with = "id")]
    pub id: Id,
    #[serde(default, deserialize_with = "text")]
    pub name: String,
    #[serde(default, deserialize_with = "text")]
    pub description: String,
    /// Parent section, for nested sections.
    #[serde(default, rename = "masterSection", deserialize_with = "opt_id")]
    pub master_section: Option<Id>,
}

/// A subnet or a folder (`/folders/` returns the same shape with `isFolder` set).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subnet {
    #[serde(deserialize_with = "id")]
    pub id: Id,
    /// Network address, e.g. `10.10.1.0`. Folders report `0.0.0.0` or nothing.
    #[serde(default, deserialize_with = "text")]
    pub subnet: String,
    #[serde(default, deserialize_with = "opt_num")]
    pub mask: Option<u8>,
    #[serde(rename = "sectionId", deserialize_with = "id")]
    pub section_id: Id,
    #[serde(default, rename = "masterSubnetId", deserialize_with = "opt_id")]
    pub master_subnet_id: Option<Id>,
    /// Row id in the `vlans` table. This is not the VLAN number; look it up in [`Vlan`].
    #[serde(default, rename = "vlanId", deserialize_with = "opt_id")]
    pub vlan_id: Option<Id>,
    #[serde(default, deserialize_with = "text")]
    pub description: String,
    #[serde(default, rename = "isFolder", deserialize_with = "flag")]
    pub is_folder: bool,
    /// phpIPAM location (Administration > Locations) the subnet is at.
    #[serde(default, deserialize_with = "location_ref")]
    pub location: Option<Id>,
    /// Last edit, server time (`2026-12-10 09:49:33`); empty if never edited.
    #[serde(default, rename = "editDate", deserialize_with = "text")]
    pub edit_date: String,
}

impl Subnet {
    /// `10.10.1.0/24`, or the description for a folder (folders have no range).
    pub fn cidr(&self) -> String {
        match self.mask {
            Some(m) if !self.is_folder => format!("{}/{}", self.subnet, m),
            _ => self.subnet.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Vlan {
    /// Row id; this is what [`Subnet::vlan_id`] points at.
    #[serde(rename = "vlanId", deserialize_with = "id")]
    pub id: Id,
    /// The 802.1Q VLAN number people know the VLAN by.
    #[serde(deserialize_with = "id")]
    pub number: Id,
    #[serde(default, deserialize_with = "text")]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Address {
    #[serde(deserialize_with = "id")]
    pub id: Id,
    #[serde(rename = "subnetId", deserialize_with = "id")]
    pub subnet_id: Id,
    #[serde(default, deserialize_with = "text")]
    pub ip: String,
    #[serde(default, deserialize_with = "text")]
    pub hostname: String,
    #[serde(default, deserialize_with = "text")]
    pub mac: String,
    #[serde(default, deserialize_with = "text")]
    pub description: String,
    /// The address's own location. Often unset, in which case its subnet's location applies.
    #[serde(default, deserialize_with = "location_ref")]
    pub location: Option<Id>,
    /// Address state: a row id in phpIPAM's address tags (1 Offline, 2 Used, 3 Reserved, 4 DHCP
    /// by default). See [`Tag`].
    #[serde(default, deserialize_with = "opt_id")]
    pub tag: Option<Id>,
    #[serde(default, deserialize_with = "text")]
    pub owner: String,
    #[serde(default, deserialize_with = "flag")]
    pub is_gateway: bool,
    /// Last edit, server time; empty if never edited (phpIPAM does not set it on create).
    #[serde(default, rename = "editDate", deserialize_with = "text")]
    pub edit_date: String,
}

/// An address state ("tag" in the API), from `/addresses/tags/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    #[serde(deserialize_with = "id")]
    pub id: Id,
    /// "Used", "Reserved", "Offline", "DHCP", or a custom name.
    #[serde(default, rename = "type", deserialize_with = "text")]
    pub name: String,
}

/// A phpIPAM location (a physical site), from `/tools/locations/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Location {
    #[serde(deserialize_with = "id")]
    pub id: Id,
    #[serde(default, deserialize_with = "text")]
    pub name: String,
    #[serde(default, deserialize_with = "text")]
    pub description: String,
    /// Street address.
    #[serde(default, deserialize_with = "text")]
    pub address: String,
}

/// Number or numeric string to `u64`; `null`, `""` and `0` to `None`.
fn lenient_u64(v: &Value) -> Result<Option<u64>, String> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => n.as_u64().map(Some).ok_or_else(|| format!("expected a whole number, got {n}")),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => s.trim().parse().map(Some).map_err(|_| format!("expected a number, got {s:?}")),
        other => Err(format!("expected a number, got {other}")),
    }
}

fn opt_num<'de, D: Deserializer<'de>, T: TryFrom<u64>>(d: D) -> Result<Option<T>, D::Error> {
    let v = Value::deserialize(d)?;
    match lenient_u64(&v).map_err(serde::de::Error::custom)? {
        None => Ok(None),
        Some(n) => T::try_from(n).map(Some).map_err(|_| serde::de::Error::custom(format!("{n} is out of range"))),
    }
}

fn opt_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Id>, D::Error> {
    Ok(opt_num::<D, Id>(d)?.filter(|&n| n != 0))
}

fn id<'de, D: Deserializer<'de>>(d: D) -> Result<Id, D::Error> {
    let v = Value::deserialize(d)?;
    lenient_u64(&v).map_err(serde::de::Error::custom)?.ok_or_else(|| serde::de::Error::custom("missing id"))
}

fn flag<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::Bool(b) => b,
        other => lenient_u64(&other).map_err(serde::de::Error::custom)?.unwrap_or(0) != 0,
    })
}

/// A location reference. phpIPAM sends it in three shapes: the whole location object in subnet
/// lists, a bare id from `subnets/{id}/` and on addresses, and `[]` or `null` when unset.
fn location_ref<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Id>, D::Error> {
    match Value::deserialize(d)? {
        Value::Object(o) => lenient_u64(o.get("id").unwrap_or(&Value::Null))
            .map(|n| n.filter(|&n| n != 0))
            .map_err(serde::de::Error::custom),
        Value::Array(a) if a.is_empty() => Ok(None),
        other => lenient_u64(&other).map(|n| n.filter(|&n| n != 0)).map_err(serde::de::Error::custom),
    }
}

/// String, number or null as text (null becomes empty).
fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Null => String::new(),
        Value::String(s) => s,
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn subnet_accepts_native_and_stringified_types() {
        let native: Subnet = serde_json::from_value(json!({
            "id": 11, "subnet": "10.10.1.0", "mask": "24", "sectionId": 3,
            "masterSubnetId": 7, "vlanId": 3, "description": "Server LAN", "isFolder": 0
        }))
        .unwrap();
        let strings: Subnet = serde_json::from_value(json!({
            "id": "11", "subnet": "10.10.1.0", "mask": "24", "sectionId": "3",
            "masterSubnetId": "7", "vlanId": "3", "description": "Server LAN", "isFolder": "0"
        }))
        .unwrap();
        assert_eq!(native, strings);
        assert_eq!(native.cidr(), "10.10.1.0/24");
        assert_eq!(native.vlan_id, Some(3));
    }

    #[test]
    fn zero_null_and_empty_mean_none() {
        let s: Subnet = serde_json::from_value(json!({
            "id": 7, "subnet": "10.10.0.0", "mask": "16", "sectionId": 3,
            "masterSubnetId": 0, "vlanId": null, "description": null
        }))
        .unwrap();
        assert_eq!(s.master_subnet_id, None);
        assert_eq!(s.vlan_id, None);
        assert_eq!(s.description, "");

        let folder: Subnet = serde_json::from_value(json!({
            "id": 10, "subnet": "0.0.0.0", "mask": null, "sectionId": 4, "isFolder": 1, "description": "Lab"
        }))
        .unwrap();
        assert!(folder.is_folder);
        assert_eq!(folder.mask, None);
    }

    #[test]
    fn location_accepts_every_shape_phpipam_sends() {
        let base = json!({"id": 1, "subnet": "10.0.0.0", "mask": "8", "sectionId": 1});
        let with = |loc: Value| {
            let mut v = base.clone();
            v["location"] = loc;
            serde_json::from_value::<Subnet>(v).unwrap().location
        };
        assert_eq!(with(json!({"id": 2, "name": "Branch Utrecht", "lat": null})), Some(2));
        assert_eq!(with(json!(2)), Some(2));
        assert_eq!(with(json!("2")), Some(2));
        assert_eq!(with(json!([])), None);
        assert_eq!(with(json!(null)), None);
        assert_eq!(with(json!(0)), None);
        assert_eq!(serde_json::from_value::<Subnet>(base).unwrap().location, None);
    }

    #[test]
    fn bad_numbers_are_errors() {
        let r: Result<Subnet, _> = serde_json::from_value(json!({"id": "x", "sectionId": 1}));
        assert!(r.is_err());
        let r: Result<Subnet, _> = serde_json::from_value(json!({"id": 1, "sectionId": 1, "mask": "999"}));
        assert!(r.is_err());
    }
}
