// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

// Functions for dealing with stratis and device mapper names.

use std::fmt::{self, Display};

use strum_macros::{self};

use devicemapper::{DmNameBuf, DmUuidBuf};

pub use crate::engine::types::KeyDescription;
use crate::{
    engine::types::{DevUuid, FilesystemUuid, PoolUuid, VolumeKeyKeyDescription},
    stratis::StratisResult,
};

const FORMAT_VERSION: u16 = 1;

/// Prefix for the key descriptions added into the kernel keyring to indicate
/// that they were added by Stratis.
fn key_description_prefix() -> String {
    format!("stratis-{FORMAT_VERSION}-key-")
}

impl KeyDescription {
    /// Check if the system key description has the Stratis prefix. If so,
    /// return `Some` with the prefix stripped. If not, return `None`.
    pub fn from_system_key_desc(raw_key_desc: &str) -> Option<StratisResult<KeyDescription>> {
        let mut key_desc = raw_key_desc.to_string();
        let prefix = key_description_prefix();
        if key_desc.starts_with(prefix.as_str()) {
            key_desc.replace_range(..prefix.len(), "");
            if key_desc.is_empty() {
                None
            } else {
                Some(KeyDescription::try_from(key_desc))
            }
        } else {
            None
        }
    }

    /// Return the key description as it will be registered on the system,
    /// not as it will be displayed in Stratis. The only difference between
    /// this and the application representation is the addition of a prefix
    /// that stratisd uses internally for keeping track of which keys belong
    /// to Stratis.
    pub fn to_system_string(&self) -> String {
        format!("{}{}", key_description_prefix(), self.as_application_str())
    }
}

impl VolumeKeyKeyDescription {
    pub fn to_system_string(&self) -> String {
        format!("stratis-{FORMAT_VERSION}-vk-{}", self.uuid())
    }
}

/// Get a devicemapper name from the device UUID.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("crypt")                           5
///             + num_dashes                             4
///             + len(dev uuid)                          32
///             < 128
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 73
pub fn format_crypt_name(dev_uuid: &DevUuid) -> DmNameBuf {
    let value = format!(
        "stratis-{}-private-{}-crypt",
        FORMAT_VERSION,
        uuid_to_string!(dev_uuid)
    );
    DmNameBuf::new(value).expect("FORMAT_VERSION display length < 73")
}

/// Get a devicemapper name from the device UUID.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("crypt")                           5
///             + num_dashes                             4
///             + len(dev uuid)                          32
///             < 128
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 73
pub fn format_crypt_backstore_name(pool_uuid: &PoolUuid) -> DmNameBuf {
    let value = format!(
        "stratis-{}-private-{}-crypt",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid)
    );
    DmNameBuf::new(value).expect("FORMAT_VERSION display length < 73")
}

#[derive(Clone, Copy, strum_macros::Display)]
pub enum FlexRole {
    #[strum(serialize = "mdv")]
    MetadataVolume,
    #[strum(serialize = "thindata")]
    ThinData,
    #[strum(serialize = "thinmeta")]
    ThinMeta,
    #[strum(serialize = "thinmetaspare")]
    ThinMetaSpare,
}

#[derive(Clone, Copy)]
pub enum ThinRole {
    Filesystem(FilesystemUuid),
}

impl Display for ThinRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            ThinRole::Filesystem(uuid) => write!(f, "fs-{}", uuid_to_string!(uuid)),
        }
    }
}

#[derive(Clone, Copy, strum_macros::Display)]
#[strum(serialize_all = "lowercase")]
pub enum ThinPoolRole {
    Pool,
}

/// The various roles taken on by DM devices in the cache tier.
#[derive(Clone, Copy, strum_macros::Display)]
#[strum(serialize_all = "lowercase")]
pub enum CacheRole {
    /// The DM cache device, contains the other three devices.
    Cache,
    /// The cache sub-device of the DM cache device.
    CacheSub,
    /// The meta sub-device of the DM cache device.
    MetaSub,
    /// The origin sub-device of the DM cache device, holds the actual data.
    OriginSub,
}

/// The roles of the DM devices that exist while a pool is being migrated.
#[derive(Clone, Copy, strum_macros::Display)]
#[strum(serialize_all = "lowercase")]
pub enum MigrateRole {
    /// The dm-raid device that mirrors the source onto the destination.
    Raid1,
    /// The window onto the data region of the source cap device.
    Source,
    /// The window onto the data region of the destination cap device.
    Destination,
}

/// Format a name & uuid for the DM devices used during pool migration.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("migrate")                         7
///             + num_dashes                             5
///             + len(pool uuid)                         32
///             + max(len(MigrateRole))                  11
///             < 128 (129 for UUID)
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 57 (58 for UUID)
pub fn format_migrate_ids(pool_uuid: PoolUuid, role: MigrateRole) -> (DmNameBuf, DmUuidBuf) {
    let value = format!(
        "stratis-{}-private-{}-migrate-{}",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid),
        role
    );
    (
        DmNameBuf::new(value.clone()).expect("FORMAT_VERSION display length < 57"),
        DmUuidBuf::new(value).expect("FORMAT_VERSION display length < 58"),
    )
}

/// Format a name & uuid for the flex layer.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("flex")                            4
///             + num_dashes                             5
///             + len(pool uuid)                         32
///             + max(len(FlexRole))                     13
///             < 128 (129 for UUID)
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 60 (61 for UUID)
pub fn format_flex_ids(pool_uuid: PoolUuid, role: FlexRole) -> (DmNameBuf, DmUuidBuf) {
    let value = format!(
        "stratis-{}-private-{}-flex-{}",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid),
        role
    );
    (
        DmNameBuf::new(value.clone()).expect("FORMAT_VERSION display length < 60"),
        DmUuidBuf::new(value).expect("FORMAT_VERSION display length < 61"),
    )
}

/// Format a name & uuid for the thin layer.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("thin")                            4
///             + num_dashes                             4
///             + len(pool uuid)                         32
///             + max(len(ThinRole))                     35
///             < 128 (129 for UUID)
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 46 (47 for UUID)
pub fn format_thin_ids(pool_uuid: PoolUuid, role: ThinRole) -> (DmNameBuf, DmUuidBuf) {
    let value = format!(
        "stratis-{}-{}-thin-{}",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid),
        role
    );
    (
        DmNameBuf::new(value.clone()).expect("FORMAT_VERSION display length < 46"),
        DmUuidBuf::new(value).expect("FORMAT_VERSION display length < 47"),
    )
}

/// Format a name & uuid for the thin pool layer.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("thinpool")                        8
///             + num_dashes                             5
///             + len(pool uuid)                         32
///             + max(len(ThinPoolRole))                 4
///             < 128 (129 for UUID)
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 65 (66 for UUID)
pub fn format_thinpool_ids(pool_uuid: PoolUuid, role: ThinPoolRole) -> (DmNameBuf, DmUuidBuf) {
    let value = format!(
        "stratis-{}-private-{}-thinpool-{}",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid),
        role
    );
    (
        DmNameBuf::new(value.clone()).expect("FORMAT_VERSION display_length < 65"),
        DmUuidBuf::new(value).expect("FORMAT_VERSION display_length < 66"),
    )
}

/// Format a name & uuid for dm devices in the backstore.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("physical")                        8
///             + num_dashes                             5
///             + len(pool uuid)                         32
///             + max(len(CacheRole))                    9
///             < 128 (129 for UUID)
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 60 (61 for UUID)
pub fn format_backstore_ids(pool_uuid: PoolUuid, role: CacheRole) -> (DmNameBuf, DmUuidBuf) {
    let value = format!(
        "stratis-{}-private-{}-physical-{}",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid),
        role
    );
    (
        DmNameBuf::new(value.clone()).expect("FORMAT_VERSION display_length < 60"),
        DmUuidBuf::new(value).expect("FORMAT_VERSION display_length < 61"),
    )
}

/// Format the temporary name given to the encryption layer DM device of the
/// source pool of an in-progress migration.
///
/// Only V2 pools have an encryption layer that is named after the pool UUID,
/// so for a V1 source pool no device with this name ever exists. A V2 source
/// pool's encryption device must give up the canonical name, see
/// `format_crypt_backstore_name()`, before the destination backstore can
/// activate its own encryption layer under it.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("crypt")                           5
///             + len("migrate")                         7
///             + num_dashes                             5
///             + len(pool uuid)                         32
///             < 128
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 65
pub fn format_crypt_backstore_migrate_name(pool_uuid: PoolUuid) -> DmNameBuf {
    let value = format!(
        "stratis-{}-private-{}-crypt-migrate",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid)
    );
    DmNameBuf::new(value).expect("FORMAT_VERSION display_length < 65")
}

/// Format the temporary name given to a backstore DM device belonging to the
/// source pool of an in-progress migration.
///
/// Both backstores involved in a migration derive their DM identifiers from
/// the same pool UUID, so the source backstore's devices must give up the
/// canonical names before the destination backstore can be set up. Only the
/// name is changed; a DM device's UUID can not be changed once it has been
/// set, so the destination's devices go without a UUID until the source
/// backstore has been torn down.
///
/// Prerequisite: len(format!("{}", FORMAT_VERSION)
///             + len("stratis")                         7
///             + len("private")                         7
///             + len("physical")                        8
///             + len("migrate")                         7
///             + num_dashes                             6
///             + len(pool uuid)                         32
///             + max(len(CacheRole))                    9
///             < 128
///
/// which is equivalent to len(format!("{}", FORMAT_VERSION) < 76
pub fn format_backstore_migrate_name(pool_uuid: PoolUuid, role: CacheRole) -> DmNameBuf {
    let value = format!(
        "stratis-{}-private-{}-physical-{}-migrate",
        FORMAT_VERSION,
        uuid_to_string!(pool_uuid),
        role
    );
    DmNameBuf::new(value).expect("FORMAT_VERSION display_length < 76")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_key_desc() {
        assert!(KeyDescription::from_system_key_desc("stratis-1-key-").is_none());
        assert!(KeyDescription::from_system_key_desc("not-prefix-stratis-1-key-").is_none());
        assert_eq!(
            KeyDescription::from_system_key_desc("stratis-1-key-key_desc")
                .map(|k| k.expect("no semi-colons")),
            Some(KeyDescription::try_from("key_desc".to_string()).expect("no semi-colons"))
        );
        assert_eq!(
            KeyDescription::from_system_key_desc("stratis-1-key-stratis-1-key")
                .map(|k| k.expect("no semi-colons")),
            Some(KeyDescription::try_from("stratis-1-key".to_string()).expect("no semi-colons"))
        );
    }
}
