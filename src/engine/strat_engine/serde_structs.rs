// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Our current on-disk metadata format uses a JSON-based structure. We
// are using serde-rs, which allows us to implement serialization (to
// JSON) and deserialization (from JSON) by deriving Serialize and
// Deserialize traits.  But, our in-memory structs are too complex for
// serde to handle, and in any case it's best to not tie our real
// structs to what will be saved on disk. Therefore we have *Save
// structs. These contain simple, serde-friendly data types, and we
// can convert to or from them when saving our current state, or
// restoring state from saved metadata.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use time::UtcDateTime;

use devicemapper::{Sectors, ThinDevId};

use crate::engine::types::{DevUuid, Features, FilesystemUuid, ValidatedIntegritySpec};

const MAXIMUM_STRING_SIZE: usize = 255;

// Find the largest index which occurs on a char boundary of value which is no
// greater than len.
// TODO: Replace this method with String::floor_char_boundary when
// possible.
fn our_floor_char_boundary(value: &str, len: usize) -> usize {
    let len = std::cmp::min(len, value.len());

    let mut new_index = len;
    while !value.is_char_boundary(new_index) && new_index != 0 {
        new_index -= 1;
    }

    new_index
}

// Return a new String, split at the highest index which lies on a char
// boundary of value which is no greater than len.
fn safe_split_at(value: &str, len: usize) -> &str {
    value.split_at(our_floor_char_boundary(value, len)).0
}

// Serialize a string. Only the first MAXIMUM_STRING_SIZE bytes of the string
// are serialized.
fn serialize_string<S>(value: &str, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    str::serialize(safe_split_at(value, MAXIMUM_STRING_SIZE), serializer)
}

// Serialize an optional string. Only the first MAXIMUM_STRING_SIZE bytes of
// the string are serialized.
fn serialize_option_string<S>(value: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    Option::serialize(
        &value
            .as_ref()
            .map(|v| safe_split_at(v, MAXIMUM_STRING_SIZE)),
        serializer,
    )
}

/// Implements saving struct data to a serializable form. The form should be
/// sufficient, in conjunction with the environment, to reconstruct the
/// saved struct in all its essentials.
pub trait Recordable<T: Serialize> {
    fn record(&self) -> T;
}

/// List of optional features for pools.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize, Hash, Copy, Clone)]
pub enum PoolFeatures {
    Raid,
    Integrity,
    Encryption,
    KeyDescriptionEnabled,
    ClevisEnabled,
}

impl From<Vec<PoolFeatures>> for Features {
    fn from(v: Vec<PoolFeatures>) -> Self {
        Features {
            encryption: v.contains(&PoolFeatures::Encryption),
            key_description_enabled: v.contains(&PoolFeatures::KeyDescriptionEnabled),
            clevis_enabled: v.contains(&PoolFeatures::ClevisEnabled),
        }
    }
}

fn serialize_date_time<S>(timestamp: &Option<UtcDateTime>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_i64(timestamp.expect("is some").unix_timestamp())
}

fn deserialize_date_time<'a, D>(deserializer: D) -> Result<Option<UtcDateTime>, D::Error>
where
    D: Deserializer<'a>,
{
    match Value::deserialize(deserializer) {
        Ok(Value::Number(n)) => Ok(Some(
            UtcDateTime::from_unix_timestamp(
                n.as_i64()
                    .ok_or_else(|| serde::de::Error::custom("Invalid integer type"))?,
            )
            .map_err(|_| serde::de::Error::custom("Seconds out of bounds"))?,
        )),
        _ => Err(serde::de::Error::custom("Invalid data type")),
    }
}

// ALL structs that represent variable length metadata in pre-order
// depth-first traversal order. Note that when organized by types rather than
// values the structure is a DAG not a tree. This just means that there are
// some duplicate type definitions which are obviously not defined twice.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PoolSave {
    #[serde(serialize_with = "serialize_string")]
    pub name: String,
    pub backstore: BackstoreSave,
    pub flex_devs: FlexDevsSave,
    pub thinpool_dev: ThinPoolDevSave,
    // TODO: This data type should no longer be optional in Stratis 4.0
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default)]
    pub features: Vec<PoolFeatures>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(default)]
    #[serde(serialize_with = "serialize_date_time")]
    #[serde(deserialize_with = "deserialize_date_time")]
    pub last_reencrypt: Option<UtcDateTime>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BackstoreSave {
    pub data_tier: DataTierSave,
    pub cap: CapSave,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_tier: Option<CacheTierSave>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DataTierSave {
    pub blockdev: BlockDevSave,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity_spec: Option<ValidatedIntegritySpec>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BlockDevSave {
    pub allocs: Vec<Vec<BaseDevSave>>,
    pub devs: Vec<BaseBlockDevSave>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BaseDevSave {
    pub parent: DevUuid,
    pub start: Sectors,
    pub length: Sectors,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BaseBlockDevSave {
    pub uuid: DevUuid,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default)]
    pub integrity_meta_allocs: Vec<(Sectors, Sectors)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(serialize_with = "serialize_option_string")]
    pub user_info: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(serialize_with = "serialize_option_string")]
    pub hardware_info: Option<String>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CapSave {
    pub allocs: Vec<(Sectors, Sectors)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(default)]
    pub crypt_meta_allocs: Vec<(Sectors, Sectors)>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CacheTierSave {
    pub blockdev: BlockDevSave,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FlexDevsSave {
    pub meta_dev: Vec<(Sectors, Sectors)>,
    pub thin_meta_dev: Vec<(Sectors, Sectors)>,
    pub thin_data_dev: Vec<(Sectors, Sectors)>,
    pub thin_meta_dev_spare: Vec<(Sectors, Sectors)>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ThinPoolDevSave {
    pub data_block_size: Sectors,
    // TODO: This data type should no longer be optional in Stratis 4.0
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature_args: Option<Vec<String>>,
    // TODO: This data type should no longer be optional in Stratis 4.0
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fs_limit: Option<u64>,
    // TODO: This data type should no longer be optional in Stratis 4.0
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_overprov: Option<bool>,
}

// Struct representing filesystem metadata. This metadata is not held in the
// variable length metadata but on a separate filesystem that is maintained
// by stratisd.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FilesystemSave {
    #[serde(serialize_with = "serialize_string")]
    pub name: String,
    pub uuid: FilesystemUuid,
    pub thin_id: ThinDevId,
    pub size: Sectors,
    pub created: u64, // Unix timestamp
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fs_size_limit: Option<Sectors>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<FilesystemUuid>,
    #[serde(default)]
    pub merge: bool,
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn pool_save(last_reencrypt: Option<UtcDateTime>) -> PoolSave {
        PoolSave {
            name: "pool".to_owned(),
            backstore: BackstoreSave {
                data_tier: DataTierSave {
                    blockdev: BlockDevSave {
                        allocs: vec![],
                        devs: vec![],
                    },
                    integrity_spec: None,
                },
                cap: CapSave {
                    allocs: vec![],
                    crypt_meta_allocs: vec![],
                },
                cache_tier: None,
            },
            flex_devs: FlexDevsSave {
                meta_dev: vec![],
                thin_meta_dev: vec![],
                thin_data_dev: vec![],
                thin_meta_dev_spare: vec![],
            },
            thinpool_dev: ThinPoolDevSave {
                data_block_size: Sectors(128),
                feature_args: None,
                fs_limit: None,
                enable_overprov: None,
            },
            started: None,
            features: vec![],
            last_reencrypt,
        }
    }

    #[test]
    fn test_last_reencrypt_none() {
        let value = serde_json::to_value(pool_save(None)).unwrap();
        assert!(value.get("last_reencrypt").is_none());
        let restored: PoolSave = serde_json::from_value(value).unwrap();
        assert_eq!(restored.last_reencrypt, None);
    }

    #[test]
    fn test_last_reencrypt_invalid() {
        for invalid in [
            json!(u64::MAX),
            json!(1.0),
            json!(1.5),
            json!("2017-01-01T00:00:00Z"),
            json!(null),
            json!(false),
            json!([]),
            json!({}),
        ] {
            let mut value = serde_json::to_value(pool_save(None)).unwrap();
            value["last_reencrypt"] = invalid;
            assert_matches!(serde_json::from_value::<PoolSave>(value), Err(_));
        }
    }

    proptest! {
        #[test]
        fn test_last_reencrypt_roundtrip(
            seconds in prop_oneof![
                1 => prop::sample::select(vec![
                    UtcDateTime::MIN.unix_timestamp(),
                    -1,
                    0,
                    1,
                    1_483_228_799,
                    UtcDateTime::MAX.unix_timestamp(),
                ]),
                9 => UtcDateTime::MIN.unix_timestamp()..=UtcDateTime::MAX.unix_timestamp(),
            ],
            nanos in prop_oneof![
                1 => prop::sample::select(vec![0u32, 1, 123_456_789, 999_999_999]),
                9 => 0u32..1_000_000_000,
            ],
        ) {
            let whole_second = UtcDateTime::from_unix_timestamp(seconds).unwrap();
            let timestamp = whole_second.replace_nanosecond(nanos).unwrap();
            let value = serde_json::to_value(pool_save(Some(timestamp))).unwrap();
            prop_assert_eq!(&value["last_reencrypt"], &json!(seconds));

            let restored: PoolSave = serde_json::from_value(value).unwrap();
            prop_assert_eq!(restored.last_reencrypt, Some(whole_second));
        }

        #[test]
        fn test_last_reencrypt_invalid_seconds(
            seconds in prop_oneof![
                1 => prop::sample::select(vec![
                    UtcDateTime::MIN.unix_timestamp() - 1,
                    UtcDateTime::MAX.unix_timestamp() + 1,
                    i64::MIN,
                    i64::MAX,
                ]),
                9 => prop_oneof![
                    i64::MIN..UtcDateTime::MIN.unix_timestamp(),
                    (UtcDateTime::MAX.unix_timestamp() + 1)..=i64::MAX,
                ],
            ],
        ) {
            let mut value = serde_json::to_value(pool_save(None)).unwrap();
            value["last_reencrypt"] = json!(seconds);
            prop_assert!(serde_json::from_value::<PoolSave>(value).is_err());
        }

        #[test]
        /// Check safe splitting on random strings.
        fn test_split(s in "\\PC*", index in 0..10usize) {
            let result = safe_split_at(&s, s.len().saturating_sub(index));
            prop_assert_eq!(s.find(result), Some(0));
            // A UTF8 String character requires at most 4 bytes.
            prop_assert!(s.len() - result.len() <= index + 3);

            prop_assert!((index == 0 || s.is_empty()) || result.len() < s.len());
            prop_assert!(result.len() != s.len() || (index == 0 || s.is_empty()));
            prop_assert!(result.is_char_boundary(result.len()));

        }
    }
}
