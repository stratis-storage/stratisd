// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::{
    cmp::Ordering,
    io::{Read, Seek, SeekFrom},
};

use byteorder::{ByteOrder, LittleEndian};
use crc::{Crc, CRC_32_ISCSI};
use time::UtcDateTime;

use devicemapper::Bytes;

use crate::{
    engine::{
        shared::unsigned_to_timestamp,
        strat_engine::{
            metadata::sizes::{mda_size, MDADataSize, MDARegionSize, MDASize},
            writing::SyncAll,
        },
    },
    stratis::{StratisError, StratisResult},
};

const STRAT_REGION_HDR_VERSION: u8 = 1;
const STRAT_METADATA_VERSION: u8 = 1;
const CASTAGNOLI: Crc<u32> = Crc::<u32>::new(&CRC_32_ISCSI);

/// Manages the MDA regions which hold the variable length metadata.
#[derive(Debug, Clone)]
pub struct MDARegions {
    /// The size of a single MDA region. The MDAHeader occupies the
    /// first few bytes of its region, the rest is available for the
    /// variable length metadata.
    region_size: MDARegionSize,
    /// The MDA headers which contain information about the variable
    /// length metadata. NUM_PRIMARY_MDA_REGIONS is 2: in the general
    /// case one is more recently written than the other.
    /// A value of None indicates that no variable length metadata has been
    /// written to the MDA regions corresponding to a given MDA header.
    /// If there is Some value, then variable length metadata has been read;
    /// the MDA header's used field therefore can not be 0 bytes.
    mda_headers: [Option<MDAHeader>; mda_size::NUM_PRIMARY_MDA_REGIONS],
}

impl MDARegions {
    /// Construct a new MDA regions struct.
    pub fn new(mda_size: MDASize) -> MDARegions {
        MDARegions {
            region_size: mda_size.region_size(),
            mda_headers: [None, None],
        }
    }

    /// Calculate the offset from start of device for an MDARegion.
    fn mda_offset(header_size: Bytes, index: usize, per_region_size: Bytes) -> u128 {
        *(header_size + per_region_size * index)
    }

    /// The maximum size of variable length metadata that this region
    /// can accommodate.
    pub fn max_data_size(&self) -> MDADataSize {
        self.region_size.data_size()
    }

    /// Initialize the space allotted to all the MDA regions headers.
    /// For each MDA region, write the data corresponding to a default
    /// MDAHeader to the appropriate location. This default MDA header
    /// has all zero values.
    pub fn initialize<F>(&self, header_size: Bytes, f: &mut F) -> StratisResult<()>
    where
        F: Seek + SyncAll,
    {
        let hdr_buf = MDAHeader::default().to_buf();
        let region_size_bytes = self.region_size.sectors().bytes();
        for region in 0..mda_size::NUM_MDA_REGIONS {
            f.seek(SeekFrom::Start(convert_int!(
                MDARegions::mda_offset(header_size, region, region_size_bytes),
                u128,
                u64
            )?))?;
            f.write_all(&hdr_buf)?;
        }

        f.sync_all()?;

        Ok(())
    }

    /// Construct an MDARegions struct from data on the disk.
    /// The individual MDAHeaders in the struct may all be None, as it is
    /// possible that no variable length metadata has been written to the
    /// device on which the metadata has been written.
    ///
    /// Returns an error if there is an I/O error or if the MDA header data
    /// on the device is invalid.
    //
    // TODO: Consider whether the return type of this method should be
    // refined to distinguish between I/O errors and errors resulting from
    // invalid data representing an MDA header.
    pub fn load<F>(header_size: Bytes, mda_size: MDASize, f: &mut F) -> StratisResult<MDARegions>
    where
        F: Read + Seek,
    {
        let region_size = mda_size.region_size();
        let region_size_bytes = region_size.sectors().bytes();

        // Load a single region at the location specified by index.
        // If it appears that no metadata has been written at the location
        // return None. If it appears that there is metadata, but it has
        // been corrupted, return an error.
        let mut load_a_region = |index: usize| -> StratisResult<Option<MDAHeader>> {
            let mut hdr_buf = [0u8; mda_size::_MDA_REGION_HDR_SIZE];
            f.seek(SeekFrom::Start(convert_int!(
                MDARegions::mda_offset(header_size, index, region_size_bytes),
                u128,
                u64
            )?))?;
            f.read_exact(&mut hdr_buf)?;
            MDAHeader::from_buf(&hdr_buf)
        };

        // Get an MDAHeader for the given index.
        // If there is a failure reading the first, fall back on the
        // second. If there is a failure reading both, return an error.
        let mut get_mda = |index: usize| -> StratisResult<Option<MDAHeader>> {
            load_a_region(index)
                .map_err(|e| {
                    warn!("First MDA header is invalid: {e}");
                    e
                })
                .or_else(|_| load_a_region(index + mda_size::NUM_PRIMARY_MDA_REGIONS))
        };

        Ok(MDARegions {
            region_size,
            mda_headers: [get_mda(0)?, get_mda(1)?],
        })
    }

    /// Write metadata to the older of the metadata regions.
    /// If operation is completed, update the value of the
    /// older MDAHeader with the new values.
    /// If time specified is earlier than the last update time, return an
    /// error. If the size of the data is greater than the available space,
    /// return an error. If there is an error when writing the data, return
    /// an error.
    pub fn save_state<F>(
        &mut self,
        header_size: Bytes,
        time: &UtcDateTime,
        data: &[u8],
        f: &mut F,
    ) -> StratisResult<()>
    where
        F: Seek + SyncAll,
    {
        if self.last_update_time() >= Some(time) {
            return Err(StratisError::Msg("Overwriting newer data".into()));
        }

        let used = Bytes::from(data.len());
        let max_available = self.max_data_size().bytes();
        if used > max_available {
            let err_msg =
                format!("metadata length {used} exceeds region available {max_available}");
            return Err(StratisError::Msg(err_msg));
        }

        let header = MDAHeader {
            last_updated: *time,
            used: MetaDataSize::new(used),
            data_crc: CASTAGNOLI.checksum(data),
        };
        let hdr_buf = header.to_buf();

        // Write data to a region specified by index.
        let region_size = self.region_size.sectors().bytes();
        let mut save_region = |index: usize| -> StratisResult<()> {
            f.seek(SeekFrom::Start(convert_int!(
                MDARegions::mda_offset(header_size, index, region_size),
                u128,
                u64
            )?))?;
            f.write_all(&hdr_buf)?;
            f.write_all(data)?;
            f.sync_all()?;

            Ok(())
        };

        // TODO: Consider if there is an action that should be taken if
        // saving to one or the other region fails.
        let older_region = self.older();
        save_region(older_region)?;
        save_region(older_region + mda_size::NUM_PRIMARY_MDA_REGIONS)?;

        self.mda_headers[older_region] = Some(header);

        Ok(())
    }

    /// Load metadata from the newer MDA region.
    /// In case there is no record of metadata in regions, return None.
    /// If there is a record of metadata, and there is a failure to read
    /// the metadata, return an error.
    pub fn load_state<F>(&self, header_size: Bytes, f: &mut F) -> StratisResult<Option<Vec<u8>>>
    where
        F: Read + Seek,
    {
        let newer_region = self.newer();
        let mda = match self.mda_headers[newer_region] {
            None => return Ok(None),
            Some(ref mda) => mda,
        };
        let region_size = self.region_size.sectors().bytes();

        // Load the metadata region specified by index.
        // It is an error if the metadata can not be found.
        let mut load_region = |index: usize| -> StratisResult<Vec<u8>> {
            let offset = MDARegions::mda_offset(header_size, index, region_size)
                + mda_size::_MDA_REGION_HDR_SIZE as u128;
            f.seek(SeekFrom::Start(convert_int!(offset, u128, u64)?))?;
            mda.load_region(f)
        };

        // TODO: Figure out if there is an action to take if the
        // first read returns an error.
        load_region(newer_region)
            .or_else(|_| load_region(newer_region + mda_size::NUM_PRIMARY_MDA_REGIONS))
            .map(Some)
    }

    /// The index of the older region, or 0 if there is a tie.
    fn older(&self) -> usize {
        match (&self.mda_headers[0], &self.mda_headers[1]) {
            (&None, _) => 0,
            (_, &None) => 1,
            (Some(mda0), Some(mda1)) => match mda0.last_updated.cmp(&mda1.last_updated) {
                Ordering::Less => 0,
                Ordering::Equal | Ordering::Greater => 1,
            },
        }
    }

    /// The index of the newer region, or 1 if there is a tie.
    fn newer(&self) -> usize {
        match self.older() {
            0 => 1,
            1 => 0,
            _ => panic!("invalid val from older()"),
        }
    }

    /// The last update time for these MDA regions
    pub fn last_update_time(&self) -> Option<&UtcDateTime> {
        self.mda_headers[self.newer()]
            .as_ref()
            .map(|h| &h.last_updated)
    }

    #[cfg(test)]
    /// An invariant on MDARegions structs.
    /// 1. If an MDAHeader in the regions is not None, then its used
    ///    attribute must be greater than 0.
    /// 2. If an MDAHeader in the regions is not None, then its used
    ///    attribute must be no greater than the region allocated for it.
    pub fn invariant(&self) {
        let space_for_data = self.region_size.data_size().bytes();
        for mda in self.mda_headers.iter().flatten() {
            let data_len = mda.used.bytes();
            assert_ne!(data_len, Bytes(0));
            assert!(data_len <= space_for_data);
        }
    }
}

/// A type representing the actual size of variable length metadata written within this metadata
/// region. This amount must never be greater than the size of the region allocated for the variable
/// length metadata, which has `MDADataSize` type.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MetaDataSize(Bytes);

impl MetaDataSize {
    pub fn new(used: Bytes) -> MetaDataSize {
        MetaDataSize(used)
    }

    pub fn bytes(self) -> Bytes {
        self.0
    }
}

#[derive(Clone, Debug)]
pub struct MDAHeader {
    last_updated: UtcDateTime,

    /// Size of the variable length metadata last written in the corresponding MDA region.
    /// If no variable length has been written, the size is 0 bytes.
    used: MetaDataSize,

    data_crc: u32,
}

impl Default for MDAHeader {
    fn default() -> Self {
        Self {
            last_updated: UtcDateTime::UNIX_EPOCH,
            used: MetaDataSize::default(),
            data_crc: 0,
        }
    }
}

impl MDAHeader {
    /// Parse a valid MDAHeader from buf.
    /// If the amount used by the variable length metadata is 0, return None,
    /// as this means that no variable length metadata has been written.
    fn parse_buf(buf: &[u8; mda_size::_MDA_REGION_HDR_SIZE]) -> Option<StratisResult<MDAHeader>> {
        match LittleEndian::read_u64(&buf[8..16]) {
            0 => None,
            used => Some(
                unsigned_to_timestamp(
                    LittleEndian::read_u64(&buf[16..24]),
                    LittleEndian::read_u32(&buf[24..28]),
                )
                .map(|last_updated| MDAHeader {
                    used: MetaDataSize::new(Bytes::from(used)),
                    last_updated,
                    data_crc: LittleEndian::read_u32(&buf[4..8]),
                }),
            ),
        }
    }

    /// Get an MDAHeader from the buffer.
    /// Return an error for a bad checksum.
    /// Return None if there is no MDAHeader to be read. This is detected if the
    /// timestamp region in the buffer is 0.
    fn from_buf(buf: &[u8; mda_size::_MDA_REGION_HDR_SIZE]) -> StratisResult<Option<MDAHeader>> {
        if LittleEndian::read_u32(&buf[..4]) != CASTAGNOLI.checksum(&buf[4..]) {
            return Err(StratisError::Msg("MDA region header CRC".into()));
        }

        // Even though hdr_version is positioned later in struct, check it
        // right after the CRC
        let hdr_version = buf[28];
        if hdr_version != STRAT_REGION_HDR_VERSION {
            return Err(StratisError::Msg(format!(
                "Unknown region header version: {hdr_version}"
            )));
        }

        let metadata_version = buf[29];
        if metadata_version != STRAT_METADATA_VERSION {
            return Err(StratisError::Msg(format!(
                "Unknown metadata version: {metadata_version}"
            )));
        }

        MDAHeader::parse_buf(buf).transpose()
    }

    fn to_buf(&self) -> [u8; mda_size::_MDA_REGION_HDR_SIZE] {
        // Unsigned casts are always safe, as sec and nsec values are never negative
        assert!(self.last_updated.unix_timestamp() >= 0);

        let mut buf = [0u8; mda_size::_MDA_REGION_HDR_SIZE];

        LittleEndian::write_u32(&mut buf[4..8], self.data_crc);
        LittleEndian::write_u64(
            &mut buf[8..16],
            convert_int!(*self.used.bytes(), u128, u64).expect("Size must fit into metadata"),
        );
        LittleEndian::write_u64(&mut buf[16..24], self.last_updated.unix_timestamp() as u64);
        LittleEndian::write_u32(&mut buf[24..28], self.last_updated.nanosecond());
        buf[28] = STRAT_REGION_HDR_VERSION;
        buf[29] = STRAT_METADATA_VERSION;

        let buf_crc = CASTAGNOLI.checksum(&buf[4..mda_size::_MDA_REGION_HDR_SIZE]);
        LittleEndian::write_u32(&mut buf[..4], buf_crc);

        buf
    }

    /// Given a pre-seek()ed File, load the MDA region and return the contents.
    /// Return an error if the data can not be read, since the existence
    /// of the MDAHeader implies that the data must be available.
    // MDAHeader cannot seek because it doesn't know which region it's in
    fn load_region<F>(&self, f: &mut F) -> StratisResult<Vec<u8>>
    where
        F: Read,
    {
        let mut data_buf = vec![0u8; convert_int!(*self.used.bytes(), u128, usize)?];

        f.read_exact(&mut data_buf)?;

        if self.data_crc != CASTAGNOLI.checksum(&data_buf) {
            return Err(StratisError::Msg("MDA region data CRC".into()));
        }

        Ok(data_buf)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use proptest::{collection, num};

    use super::*;

    // The generator's upper bound is exclusive, so add one to include
    // UtcDateTime's maximum supported Unix second.
    const UTC_TIMESTAMP_SECS_BOUND: i64 = UtcDateTime::MAX.unix_timestamp() + 1;
    const UTC_TIMESTAMP_NSECS_BOUND: u32 = 1_000_000_000u32;

    #[test]
    /// Verify that default MDAHeader is all 0s except for CRC and versions.
    fn test_default_mda_header() {
        let buf = MDAHeader::default().to_buf();

        // First 4 bytes is CRC. Then:
        assert!(buf[4..28].iter().all(|x| *x == 0u8));
        assert_eq!(buf[28], STRAT_REGION_HDR_VERSION);
        assert_eq!(buf[29], STRAT_METADATA_VERSION);
        assert!(buf[30..].iter().all(|x| *x == 0u8));
    }

    #[test]
    /// Verify that loading the MDARegions fails if the regions are all 0s.
    /// Verify that loading MDARegions succeeds if the regions are properly
    /// initialized.
    fn test_reading_mda_regions() {
        let offset = Bytes(100);
        let buf_length = convert_test!(
            *(offset + MDASize::default().sectors().bytes()),
            u128,
            usize
        );
        let mut buf = Cursor::new(vec![0; buf_length]);
        assert_matches!(
            MDARegions::load(offset, MDASize::default(), &mut buf),
            Err(_)
        );

        let mda_regions = MDARegions::new(MDASize::default());
        mda_regions.initialize(offset, &mut buf).unwrap();
        let regions = MDARegions::load(offset, MDASize::default(), &mut buf).unwrap();
        regions.invariant();

        assert_matches!(regions.last_update_time(), None);
    }

    #[test]
    fn test_mda_timestamp_boundaries() {
        for seconds in [
            0,
            1,
            1_483_228_799,
            UtcDateTime::MAX.unix_timestamp() as u64,
        ] {
            for nanos in [0, 1, 123_456_789, 999_999_999] {
                let timestamp = unsigned_to_timestamp(seconds, nanos).unwrap();
                let header = MDAHeader {
                    last_updated: timestamp,
                    used: MetaDataSize::new(Bytes(1)),
                    data_crc: 0,
                };
                let buf = header.to_buf();
                assert_eq!(&buf[16..24], &seconds.to_le_bytes());
                assert_eq!(&buf[24..28], &nanos.to_le_bytes());
                let restored = MDAHeader::from_buf(&buf).unwrap().unwrap();
                assert_eq!(restored.last_updated, timestamp);
            }
        }
    }

    #[test]
    fn test_mda_timestamp_invalid() {
        let header = MDAHeader {
            used: MetaDataSize::new(Bytes(1)),
            ..MDAHeader::default()
        };
        for (seconds, nanos) in [
            (UtcDateTime::MAX.unix_timestamp() as u64 + 1, 0),
            (i64::MAX as u64, 0),
            (u64::MAX, 0),
            (0, 1_000_000_000),
            (1_483_228_799, 1_000_000_000),
            (1_483_228_799, 1_999_999_999),
            (0, u32::MAX),
        ] {
            let mut buf = header.to_buf();
            LittleEndian::write_u64(&mut buf[16..24], seconds);
            LittleEndian::write_u32(&mut buf[24..28], nanos);
            // Keep the checksum valid so timestamp validation is exercised.
            let crc = CASTAGNOLI.checksum(&buf[4..]);
            LittleEndian::write_u32(&mut buf[..4], crc);
            assert_matches!(MDAHeader::from_buf(&buf), Err(_));
        }
    }

    proptest! {
        #[test]
        /// Using an arbitrary data buffer, construct an mda header buffer
        /// Read the mda header buffer twice.
        /// Verify that the resulting MDAHeaders have all equal components.
        /// Verify timestamp and data CRC against original values.
        fn mda_header(ref data in collection::vec(num::u8::ANY, 1..100),
                      // sec < 0: unwritable timestamp
                      sec in 0..UTC_TIMESTAMP_SECS_BOUND,
                      nsec in 0..UTC_TIMESTAMP_NSECS_BOUND) {

            let header = MDAHeader {
                last_updated: UtcDateTime::from_unix_timestamp(sec)
                    .and_then(|timestamp| timestamp.replace_nanosecond(nsec))
                    .expect("values are correct by construction"),
                used: MetaDataSize::new(Bytes::from(data.len())),
                data_crc: CASTAGNOLI.checksum(data),
            };
            let buf = header.to_buf();
            let mda1 = MDAHeader::from_buf(&buf).unwrap().unwrap();
            let mda2 = MDAHeader::from_buf(&buf).unwrap().unwrap();

            prop_assert_eq!(mda1.last_updated, mda2.last_updated);
            prop_assert_eq!(mda1.used, mda2.used);
            prop_assert_eq!(mda1.data_crc, mda2.data_crc);
            prop_assert_eq!(header.last_updated, mda1.last_updated);
            prop_assert_eq!(header.data_crc, mda1.data_crc);
        }
    }

    /// Verify that bad crc causes an error.
    #[test]
    fn test_from_buf_crc_error() {
        let data = [0u8; 3];

        let header = MDAHeader {
            last_updated: UtcDateTime::now(),
            used: MetaDataSize::new(Bytes::from(data.len())),
            data_crc: CASTAGNOLI.checksum(&data),
        };
        let mut buf = header.to_buf();
        LittleEndian::write_u32(&mut buf[..4], 0u32);
        assert_matches!(MDAHeader::from_buf(&buf), Err(_));
    }
}
