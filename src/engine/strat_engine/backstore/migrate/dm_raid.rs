// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::{thread::sleep, time::Duration};

use devicemapper::{DevId, Device, DmOptions, Sectors};

use crate::{
    engine::{
        strat_engine::{
            dm::get_dm,
            names::{format_migrate_ids, MigrateRole},
        },
        types::PoolUuid,
    },
    stratis::{StratisError, StratisResult},
};

/// Create and activate a private DM device with a single-line table.
fn create_device(
    pool_uuid: PoolUuid,
    role: MigrateRole,
    length: Sectors,
    target_type: &str,
    params: String,
) -> StratisResult<Device> {
    let dm = get_dm();
    let (dm_name, dm_uuid) = format_migrate_ids(pool_uuid, role);
    let table = vec![(0, *length, target_type.to_string(), params)];

    let devinfo = dm.device_create(&dm_name, Some(&dm_uuid), DmOptions::private())?;
    dm.table_load(&DevId::Name(&dm_name), &table, DmOptions::default())?;
    dm.device_suspend(&DevId::Name(&dm_name), DmOptions::default())?;

    Ok(devinfo.device())
}

/// Mirror `length` sectors of `source`, starting at `source_offset`, onto
/// `destination`, starting at `destination_offset`.
///
/// Each region is exposed through a linear window device and the windows are
/// mirrored with dm-raid. The returned mirror device presents the source
/// region starting at offset 0, so a device that addresses the source region
/// at offset `source_offset + n` must address the mirror at offset `n`.
///
/// On failure any devices that were created are removed again.
pub fn set_up_raid_array(
    pool_uuid: PoolUuid,
    source: Device,
    source_offset: Sectors,
    destination: Device,
    destination_offset: Sectors,
    length: Sectors,
) -> StratisResult<Device> {
    let set_up = || {
        let source_window = create_device(
            pool_uuid,
            MigrateRole::Source,
            length,
            "linear",
            format!("{source} {}", *source_offset),
        )?;
        let destination_window = create_device(
            pool_uuid,
            MigrateRole::Destination,
            length,
            "linear",
            format!("{destination} {}", *destination_offset),
        )?;
        create_device(
            pool_uuid,
            MigrateRole::Raid1,
            length,
            "raid",
            format!("raid1 3 128 rebuild 1 2 - {source_window} - {destination_window}"),
        )
    };

    set_up().inspect_err(|_| {
        if let Err(e) = tear_down_raid(pool_uuid) {
            warn!("Failed to remove devices left over from failed migration mirror setup: {e}");
        }
    })
}

pub fn wait_on_sync_completion(pool_uuid: PoolUuid) -> StratisResult<()> {
    let dm = get_dm();
    let (dm_name, _) = format_migrate_ids(pool_uuid, MigrateRole::Raid1);

    loop {
        sleep(Duration::from_millis(100));
        let (_, table_status) = dm.table_status(&DevId::Name(&dm_name), DmOptions::private())?;
        let mut all_statuses = Vec::new();
        for (_, _, ty, status) in table_status {
            if ty == "raid" {
                let sync_status = status.split(" ").nth(4).ok_or_else(|| {
                    StratisError::Msg(format!(
                        "dm-raid status did not have the expected format: {status}"
                    ))
                })?;
                all_statuses.push(sync_status.to_string());
            }
        }
        if all_statuses.iter().all(|s| s == "idle") {
            break;
        }
    }

    Ok(())
}

/// Remove the mirror device and the window devices beneath it. Devices that
/// do not exist are skipped.
pub fn tear_down_raid(pool_uuid: PoolUuid) -> StratisResult<()> {
    let dm = get_dm();
    let existing = dm
        .list_devices()?
        .into_iter()
        .map(|(name, _, _)| name)
        .collect::<Vec<_>>();

    for role in [
        MigrateRole::Raid1,
        MigrateRole::Destination,
        MigrateRole::Source,
    ] {
        let (dm_name, _) = format_migrate_ids(pool_uuid, role);
        if existing.contains(&dm_name) {
            dm.device_remove(&DevId::Name(&dm_name), DmOptions::private())?;
        }
    }

    Ok(())
}
