use crate::j2534::{J2534Failure, PassThruApi, is_standard_obd_flow_control_route};
use lognook_j2534_protocol::{
    J2534Identity, MAX_MODE01_PIDS_PER_GROUP, MAX_SUBARU_SSM_ADDRESSES, Medg981CanFrame,
    Medg981Read, Medg981Transport, Mode01BatchGroupResponse, Mode01Payload, Mode09Response,
    OemCandidateRequestKind, OemCandidateResponse,
    StandardDtcResponse, StandardDtcService, SubaruSsmReadPayload, WorkerErrorKind,
    is_supported_mode09_pid,
};
use lognook_j2534_protocol::subaru_ssm::{
    build_ecu_init, build_read_addresses, parse_ssm2_frame,
};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const MAX_CACHED_OEM_FILTERS: usize = 2;
const SSM2_ADDRESS_BATCH_SIZE: usize = 32;
const SSM2_READ_TIMEOUT_MS: u32 = 2_500;
const MEDG_KEEPALIVE_INTERVAL: Duration = Duration::from_millis(1_250);
const MEDG_CAN5_ARM: [u8; 16] = [
    0x3D, 0x24, 0x00, 0x80, 0xBE, 0x70, 0x00, 0x08, b'C', b'A', b'N', b'5', 0x00, 0x00, 0x02,
    0x58,
];
const MEDG_CAN5_REFRESH: [u8; 12] = [
    0x3D, 0x24, 0x00, 0x80, 0xBE, 0x74, 0x00, 0x04, 0x00, 0x00, 0x02, 0x58,
];
const MEDG_CAN5_STOP: [u8; 16] = [
    0x3D, 0x24, 0x00, 0x80, 0xBE, 0x70, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
];

// Live-verified 15-DID periodic table for MEDG9.8.1 (all addresses <= 0x0080A457,
// max 7 payload bytes per DID, sent strictly 1 segment per 10-byte 0x2C 02 call).
const MEDG_PERIODIC_DIDS: &[(u8, &[(u32, u8)])] = &[
    (
        0x00,
        &[
            (0x0080_383C, 4), // rpm
            (0x0080_35A8, 1), // gear_pn
            (0x007F_8B64, 1), // tr_reason
            (0x007F_8A9B, 1), // cyl_cut
        ],
    ),
    (
        0x01,
        &[
            (0x0080_70A8, 4), // knock_adj
            (0x007F_96D5, 1), // selectshift
            (0x007F_98A0, 1), // brake_a
        ],
    ),
    (
        0x02,
        &[
            (0x0080_71E4, 4), // spark_cyl1
            (0x007F_9DD4, 1), // pad_b
            (0x007F_9DD5, 1), // pad_a
        ],
    ),
    (0x03, &[(0x0080_272C, 4)]), // lambda_act
    (0x04, &[(0x0080_2F64, 4)]), // rail_act
    (0x05, &[(0x0080_40B4, 4)]), // wgdc
    (0x06, &[(0x0080_1BD4, 4)]), // vct_des
    (0x07, &[(0x0080_1698, 4)]), // pedal
    (0x08, &[(0x007F_9440, 4)]), // vss_mph
    (0x09, &[(0x0080_0A58, 4)]), // ect_f
    (0x0A, &[(0x0080_2064, 4)]), // act_f (post-IC Manifold ACT)
    (0x0B, &[(0x0080_41D8, 4)]), // tip_des_inhg
    (0x0C, &[(0x0080_3000, 4)]), // rail_des
    (0x0D, &[(0x0080_3704, 4)]), // lambda_wot
    (0x0E, &[(0x0080_3FE0, 4)]), // tip_act_raw
];

/// Exact 64-round 24-bit Ford App UDS 0x27 Level A key (0x0043D07C, secret "DEDOI").
pub(crate) fn app_key_level_a(seed24: u32) -> u32 {
    let swapped = ((seed24 & 0xFF) << 16) | (seed24 & 0xFF00) | ((seed24 >> 16) & 0xFF);
    let words = [(0x44_u32 << 24) | swapped, 0x4544_4F49_u32];
    let mut r8: u32 = 0x00C5_41A9;
    for word in words {
        let mut r10 = word;
        for _ in 0..32 {
            let b = (r10 ^ r8) & 1;
            r8 = (b << 23) | (r8 >> 1);
            let r9 = (r8 >> 23) & 1;
            if r9 != 0 {
                for sh in [20, 15, 12, 5, 3] {
                    r8 ^= 1 << sh;
                }
            }
            r10 >>= 1;
        }
    }
    let out = (((r8 >> 4) & 0xFF) << 16)
        | (((r8 >> 12) & 0xF) << 12)
        | (((r8 >> 20) & 0xF) << 8)
        | ((r8 & 0xF) << 4)
        | ((r8 >> 16) & 0xF);
    out & 0x00FF_FFFF
}

pub(crate) struct J2534Session {
    api: Box<dyn PassThruApi>,
    device: Option<u32>,
    channel: Option<u32>,
    can_channel: Option<u32>,
    expected_ecu: Option<u16>,
    subaru_ssm: bool,
    medg_keepalive_at: Option<Instant>,
    medg_transport: Medg981Transport,
    medg_can5_armed: bool,
    medg_periodic_active: bool,
    initialized_ssm_ecus: HashSet<u8>,
    // LRU order: least recently used OEM route filter first.
    oem_filters: Vec<(u16, u16, u32)>,
}

impl J2534Session {
    pub(crate) fn open(api: Box<dyn PassThruApi>) -> Result<Self, J2534Failure> {
        let mut session = Self {
            api,
            device: None,
            channel: None,
            can_channel: None,
            expected_ecu: None,
            subaru_ssm: false,
            medg_keepalive_at: None,
            medg_transport: Medg981Transport::Polling,
            medg_can5_armed: false,
            medg_periodic_active: false,
            initialized_ssm_ecus: HashSet::new(),
            oem_filters: Vec::new(),
        };
        session.device = Some(session.api.open_device()?);
        Ok(session)
    }

    pub(crate) fn identity(&mut self) -> Result<J2534Identity, J2534Failure> {
        let device = self.device.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ProviderNotFound,
                "J2534 provider is not open",
            )
        })?;
        let identity = self.api.read_version(device)?;
        if identity.api_version.trim() != "04.04" {
            return Err(J2534Failure::new(
                WorkerErrorKind::UnsupportedApi,
                format!("Expected J2534 API 04.04, got {}", identity.api_version),
            ));
        }
        Ok(identity)
    }

    #[cfg(test)]
    pub(crate) fn connect(&mut self) -> Result<J2534Identity, J2534Failure> {
        self.connect_with_progress(&mut |_| {})
    }

    pub(crate) fn connect_with_progress(
        &mut self,
        progress: &mut dyn FnMut(&str),
    ) -> Result<J2534Identity, J2534Failure> {
        if self.channel.is_some() {
            return Err(J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is already connected",
            ));
        }
        progress("version_read");
        let identity = self.identity()?;
        let device = self.device.expect("identity checked the device");
        progress("channel_connect");
        let channel = self.api.connect_iso15765(device)?;
        self.channel = Some(channel);
        progress("filter_setup");
        self.api.start_obd_filter(channel)?;
        Ok(identity)
    }

    pub(crate) fn connect_subaru_ssm_with_progress(
        &mut self,
        progress: &mut dyn FnMut(&str),
    ) -> Result<J2534Identity, J2534Failure> {
        if self.channel.is_some() {
            return Err(J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is already connected",
            ));
        }
        progress("version_read");
        let identity = self.identity()?;
        let device = self.device.expect("identity checked the device");
        progress("channel_connect");
        let channel = self.api.connect_subaru_ssm(device)?;
        self.channel = Some(channel);
        progress("filter_setup");
        self.api.start_subaru_ssm_filter(channel)?;
        self.subaru_ssm = true;
        Ok(identity)
    }

    pub(crate) fn connect_medg981_with_progress(
        &mut self,
        can5: bool,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(J2534Identity, Medg981Transport), J2534Failure> {
        let identity = self.connect_with_progress(progress)?;
        let device = self.device.expect("connected MEDG device");
        let channel = self.channel.expect("connected MEDG channel");
        // Even a lost session-start reply can leave the ECU in the extended session.
        self.medg_keepalive_at = Some(Instant::now() + MEDG_KEEPALIVE_INTERVAL);
        self.medg_transport = Medg981Transport::Polling;
        self.medg_can5_armed = false;
        self.medg_periodic_active = false;

        progress("medg_extended_session");
        self.api.read_medg981(channel, &[0x10, 0x03], 400)?;
        progress("medg_strategy_verification");
        let strategy = self
            .api
            .read_medg981(channel, &[0x23, 0x14, 0, 1, 0, 0x8b, 14], 500)?;
        if strategy != b"BA8A-14C204-KE" {
            return Err(J2534Failure::new(
                WorkerErrorKind::MalformedResponse,
                "ECU strategy does not match BA8A-14C204-KE",
            ));
        }

        // Open secondary raw CAN 0x6A0..0x6A7 channel (best-effort) for fast streaming.
        let can_channel = match self.api.connect_can_500k(device) {
            Ok(can_ch) => match self.api.start_can_6a0_filter(can_ch) {
                Ok(()) => {
                    self.can_channel = Some(can_ch);
                    Some(can_ch)
                }
                Err(_) => {
                    let _ = self.api.disconnect(can_ch);
                    None
                }
            },
            Err(_) => None,
        };

        if let Some(can_ch) = can_channel {
            if can5 && self.try_enable_medg_can5(channel, can_ch, progress) {
                self.medg_transport = Medg981Transport::Can5;
                progress("medg_transport_can5");
                return Ok((identity, self.medg_transport));
            }
            if self.try_enable_medg_periodic_2a(channel, can_ch, progress) {
                self.medg_transport = Medg981Transport::Periodic2a;
                progress("medg_transport_periodic_2a");
                return Ok((identity, self.medg_transport));
            }
        }

        progress("medg_transport_polling");
        Ok((identity, self.medg_transport))
    }

    fn unlock_medg_app_level_a(&mut self, channel: u32) -> bool {
        let Ok(seed_resp) = self.api.read_medg981(channel, &[0x27, 0x03], 400) else {
            return false;
        };
        if seed_resp.len() < 5 || seed_resp[0] != 0x67 || seed_resp[1] != 0x03 {
            return false;
        }
        let seed = (u32::from(seed_resp[2]) << 16)
            | (u32::from(seed_resp[3]) << 8)
            | u32::from(seed_resp[4]);
        if seed == 0 {
            return true;
        }
        let key = app_key_level_a(seed);
        let key_req = [
            0x27,
            0x04,
            ((key >> 16) & 0xFF) as u8,
            ((key >> 8) & 0xFF) as u8,
            (key & 0xFF) as u8,
        ];
        self.api
            .read_medg981(channel, &key_req, 400)
            .is_ok_and(|resp| resp.starts_with(&[0x67, 0x04]))
    }

    fn try_enable_medg_can5(
        &mut self,
        channel: u32,
        can_ch: u32,
        progress: &mut dyn FnMut(&str),
    ) -> bool {
        progress("medg_can5_probe");
        let Ok(bld1) = self
            .api
            .read_medg981(channel, &[0x23, 0x14, 0x00, 0x80, 0xBE, 0x60, 0x10], 400)
        else {
            return false;
        };
        if bld1.len() < 16 || &bld1[..4] != b"BLD1" {
            return false;
        }
        let flags = u32::from_be_bytes([bld1[4], bld1[5], bld1[6], bld1[7]]);
        if flags & 0x20 == 0 {
            return false;
        }
        if !self.unlock_medg_app_level_a(channel) {
            return false;
        }
        if self.api.read_medg981(channel, &MEDG_CAN5_ARM, 400).is_err() {
            return false;
        }
        self.medg_can5_armed = true;

        // Verify a complete 0x6A0..=0x6A4 burst sharing one seq byte within 500 ms.
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut active_seq: Option<u8> = None;
        let mut mask: u8 = 0;
        while Instant::now() < deadline {
            let Ok(frames) = self.api.read_can_6a0_frames(can_ch, 16, 40) else {
                break;
            };
            for frame in frames {
                if !(0x6A0..=0x6A4).contains(&frame.arb_id) || frame.data.len() < 8 {
                    continue;
                }
                let seq = frame.data[0];
                if frame.arb_id == 0x6A0 {
                    active_seq = Some(seq);
                    mask = 0x01;
                } else if active_seq == Some(seq) {
                    mask |= 1 << (frame.arb_id - 0x6A0);
                    if mask == 0x1F {
                        return true;
                    }
                }
            }
        }

        // Did not verify a complete burst — disarm immediately.
        let _ = self.api.read_medg981(channel, &MEDG_CAN5_STOP, 300);
        self.medg_can5_armed = false;
        false
    }

    fn try_enable_medg_periodic_2a(
        &mut self,
        channel: u32,
        can_ch: u32,
        progress: &mut dyn FnMut(&str),
    ) -> bool {
        progress("medg_periodic_2a_setup");
        let _ = self.api.read_medg981(channel, &[0x2A, 0x04], 250);
        let _ = self.api.read_medg981(channel, &[0x2C, 0x03], 250);

        let mut unlocked = false;
        let mut defined_pids = Vec::with_capacity(MEDG_PERIODIC_DIDS.len());
        for &(pid_lo, segs) in MEDG_PERIODIC_DIDS {
            let mut seg_idx = 0;
            let mut pid_ok = true;
            while seg_idx < segs.len() {
                let (addr, len) = segs[seg_idx];
                let addr_be = addr.to_be_bytes();
                let req = [
                    0x2C, 0x02, 0xF2, pid_lo, 0x14, addr_be[0], addr_be[1], addr_be[2], addr_be[3],
                    len,
                ];
                match self.api.read_medg981(channel, &req, 400) {
                    Ok(resp) if resp.first() == Some(&0x6C) => {
                        seg_idx += 1;
                    }
                    Err(error) if !unlocked && error.message.contains("NRC 33") => {
                        unlocked = true;
                        if !self.unlock_medg_app_level_a(channel) {
                            pid_ok = false;
                            break;
                        }
                    }
                    _ => {
                        pid_ok = false;
                        break;
                    }
                }
            }
            if !pid_ok {
                break;
            }
            defined_pids.push(pid_lo);
        }

        if defined_pids.contains(&0x00) {
            let mut start_req = Vec::with_capacity(2 + defined_pids.len());
            start_req.push(0x2A);
            start_req.push(0x03);
            start_req.extend_from_slice(&defined_pids);
            if self
                .api
                .read_medg981(channel, &start_req, 400)
                .is_ok_and(|resp| resp.first() == Some(&0x6A))
            {
                let deadline = Instant::now() + Duration::from_millis(400);
                while Instant::now() < deadline {
                    if let Ok(frames) = self.api.read_can_6a0_frames(can_ch, 8, 50)
                        && frames
                            .iter()
                            .any(|frame| frame.arb_id == 0x6A0 || frame.arb_id == 0x6A1)
                    {
                        self.medg_periodic_active = true;
                        return true;
                    }
                }
            }
        }

        let _ = self.api.read_medg981(channel, &[0x2A, 0x04], 250);
        let _ = self.api.read_medg981(channel, &[0x2C, 0x03], 250);
        false
    }

    fn maintain_medg_keepalive(&mut self) -> Result<(), J2534Failure> {
        let keepalive_at = self.medg_keepalive_at.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "Connect in MEDG9.8.1 mode before reading",
            )
        })?;
        let channel = self.channel.expect("connected MEDG channel");
        if Instant::now() >= keepalive_at {
            self.api
                .read_medg981(channel, &[0x3e, 0], 120)
                .map_err(|error| {
                    J2534Failure::new(
                        WorkerErrorKind::ChannelFailed,
                        format!("MEDG9.8.1 session keepalive failed: {error}"),
                    )
                })?;
            if self.medg_can5_armed {
                self.api
                    .read_medg981(channel, &MEDG_CAN5_REFRESH, 150)
                    .map_err(|error| {
                        J2534Failure::new(
                            WorkerErrorKind::ChannelFailed,
                            format!("MEDG9.8.1 CAN5 TTL refresh failed: {error}"),
                        )
                    })?;
            }
            self.medg_keepalive_at = Some(Instant::now() + MEDG_KEEPALIVE_INTERVAL);
        }
        Ok(())
    }

    #[cfg(all(target_os = "windows", target_arch = "x86"))]
    pub(crate) fn is_medg981(&self) -> bool {
        self.medg_keepalive_at.is_some()
    }

    pub(crate) fn drain_medg981(
        &mut self,
        timeout_ms: u32,
    ) -> Result<(Medg981Transport, Vec<Medg981CanFrame>), J2534Failure> {
        self.maintain_medg_keepalive()?;
        if self.medg_transport == Medg981Transport::Polling {
            return Ok((Medg981Transport::Polling, Vec::new()));
        }
        let Some(can_ch) = self.can_channel else {
            return Ok((Medg981Transport::Polling, Vec::new()));
        };
        let frames = self
            .api
            .read_can_6a0_frames(can_ch, 32, timeout_ms.clamp(1, 500))?;
        Ok((self.medg_transport, frames))
    }

    pub(crate) fn read_medg981(&mut self, item: Medg981Read) -> Result<Vec<u8>, J2534Failure> {
        self.maintain_medg_keepalive()?;
        let channel = self.channel.expect("connected MEDG channel");
        // Service 23 does not echo a RAM address. Different reply lengths distinguish
        // Knock (4 B) and Ignition (5 B) even if a late response arrives on the next read.
        let (request, truncate_to_4): (&[u8], bool) = match item {
            Medg981Read::Map => (&[1, 0x0b], false),
            Medg981Read::Baro => (&[1, 0x33], false),
            Medg981Read::Knock => (&[0x23, 0x14, 0, 0x80, 0x70, 0xa8, 4], true),
            Medg981Read::Ignition => (&[0x23, 0x14, 0, 0x80, 0x71, 0xe4, 5], true),
        };
        let mut data = self.api.read_medg981(channel, request, 200)?;
        if truncate_to_4 {
            data.truncate(4);
        }
        Ok(data)
    }

    pub(crate) fn read_subaru_ssm_addresses(
        &mut self,
        candidate_ids: &[String],
        source_id: &str,
        catalog_sha256: &str,
        ecu_address: u8,
        tool_address: u8,
        addresses: &[u32],
    ) -> Result<SubaruSsmReadPayload, J2534Failure> {
        if !self.subaru_ssm {
            return Err(J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "OpenPort is not connected in Subaru SSM K-Line mode",
            ));
        }
        lognook_j2534_protocol::validate_subaru_ssm_request_fields(
            candidate_ids,
            source_id,
            catalog_sha256,
            ecu_address,
            tool_address,
            addresses,
        )
        .map_err(|error| J2534Failure::new(WorkerErrorKind::MalformedResponse, error.to_string()))?;
        if ecu_address == 0
            || ecu_address >= tool_address
            || tool_address != 0xf0
            || addresses.is_empty()
            || addresses.len() > MAX_SUBARU_SSM_ADDRESSES
            || addresses.iter().any(|address| *address > 0x00ff_ffff)
        {
            return Err(J2534Failure::new(
                WorkerErrorKind::MalformedResponse,
                "Subaru SSM read needs a valid ECU route and 1-256 24-bit addresses",
            ));
        }
        let channel = self.channel.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 K-Line channel is not connected",
            )
        })?;
        let started = Instant::now();
        let mut init_frame = None;
        let mut read_frames = Vec::new();
        let mut values = Vec::with_capacity(addresses.len());
        if !self.initialized_ssm_ecus.contains(&ecu_address) {
            let request = build_ecu_init(ecu_address, tool_address);
            let exchange = self.api.exchange_subaru_ssm(
                channel,
                &request,
                ecu_address,
                tool_address,
                SSM2_READ_TIMEOUT_MS,
            )?;
            let parsed = parse_ssm2_frame(&exchange.response_frame, ecu_address, tool_address)
                .map_err(|detail| {
                    J2534Failure::new(WorkerErrorKind::MalformedResponse, detail)
                })?;
            if parsed.payload.first() != Some(&0xff) {
                return Err(J2534Failure::new(
                    WorkerErrorKind::MalformedResponse,
                    format!(
                        "Subaru SSM ECU init returned an unexpected response byte ({} bytes)",
                        parsed.payload.len()
                    ),
                ));
            }
            init_frame = Some(hex_bytes(&exchange.response_frame));
            self.initialized_ssm_ecus.insert(ecu_address);
        }
        for address_chunk in addresses.chunks(SSM2_ADDRESS_BATCH_SIZE) {
            let request = build_read_addresses(ecu_address, tool_address, address_chunk)
                .map_err(|detail| {
                    J2534Failure::new(WorkerErrorKind::MalformedResponse, detail)
                })?;
            let exchange = self.api.exchange_subaru_ssm(
                channel,
                &request,
                ecu_address,
                tool_address,
                SSM2_READ_TIMEOUT_MS,
            )?;
            let parsed = parse_ssm2_frame(&exchange.response_frame, ecu_address, tool_address)
                .map_err(|detail| {
                    J2534Failure::new(WorkerErrorKind::MalformedResponse, detail)
                })?;
            if parsed.payload.first() != Some(&0xe8)
                || parsed.payload.len() != address_chunk.len() + 1
            {
                return Err(J2534Failure::new(
                    WorkerErrorKind::MalformedResponse,
                    format!(
                        "Subaru SSM address read expected E8 plus {} data bytes, received {} bytes",
                        address_chunk.len(),
                        parsed.payload.len()
                    ),
                ));
            }
            values.extend_from_slice(&parsed.payload[1..]);
            read_frames.push(hex_bytes(&exchange.response_frame));
        }
        Ok(SubaruSsmReadPayload {
            ecu_address,
            tool_address,
            addresses: addresses.to_vec(),
            values,
            init_frame,
            read_frames,
            latency_us: started.elapsed().as_micros().min(u64::MAX as u128) as u64,
        })
    }

    pub(crate) fn discover_mode01(&mut self) -> Result<Vec<Mode01Payload>, J2534Failure> {
        self.expected_ecu = None;
        let mut responses = Vec::new();
        for pid in [0x00, 0x20, 0x40, 0x60, 0x80, 0xA0, 0xC0, 0xE0] {
            let page = self.read_mode01(pid)?;
            let follows = page.len() == 1
                && page[0].bytes.len() == 6
                && page[0].bytes[0] == 0x41
                && page[0].bytes[1] == pid
                && page[0].bytes[5] & 0x01 != 0;
            responses.extend(page);
            if !follows {
                break;
            }
        }
        if let Some(first) = responses.first()
            && responses
                .iter()
                .all(|reply| reply.ecu_id.eq_ignore_ascii_case(&first.ecu_id))
            && let Ok(ecu @ 0x7E8..=0x7EF) = u16::from_str_radix(&first.ecu_id, 16)
        {
            self.expected_ecu = Some(ecu);
        }
        Ok(responses)
    }

    pub(crate) fn read_mode01(&mut self, pid: u8) -> Result<Vec<Mode01Payload>, J2534Failure> {
        let channel = self.channel.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is not connected",
            )
        })?;
        self.api.read_mode01(channel, pid, 250, self.expected_ecu)
    }

    pub(crate) fn read_mode01_batch(
        &mut self,
        groups: &[Vec<u8>],
    ) -> Result<Vec<Mode01BatchGroupResponse>, J2534Failure> {
        let channel = self.channel.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is not connected",
            )
        })?;
        let mut results = Vec::with_capacity(groups.len());
        for pids in groups {
            if pids.is_empty() || pids.len() > MAX_MODE01_PIDS_PER_GROUP {
                results.push(Mode01BatchGroupResponse::Error {
                    kind: WorkerErrorKind::MalformedResponse,
                    message: format!(
                        "Mode 01 PID group must contain 1-{MAX_MODE01_PIDS_PER_GROUP} PIDs"
                    ),
                });
                continue;
            }
            match self
                .api
                .read_mode01_group(channel, pids, 250, self.expected_ecu)
            {
                Ok(responses) => {
                    results.push(Mode01BatchGroupResponse::Payloads { responses });
                }
                Err(error) => {
                    let fatal = matches!(
                        error.kind,
                        WorkerErrorKind::ProviderOpenFailed
                            | WorkerErrorKind::UnsupportedApi
                            | WorkerErrorKind::ChannelFailed
                            | WorkerErrorKind::PassThruFailed
                            | WorkerErrorKind::IpcFailure
                    );
                    if fatal {
                        return Err(error);
                    }
                    results.push(Mode01BatchGroupResponse::Error {
                        kind: error.kind,
                        message: error.message,
                    });
                }
            }
        }
        Ok(results)
    }

    pub(crate) fn read_mode09(&mut self, pid: u8) -> Result<Vec<Mode09Response>, J2534Failure> {
        if !is_supported_mode09_pid(pid) {
            return Err(J2534Failure::new(
                WorkerErrorKind::MalformedResponse,
                format!("Mode 09 PID {pid:02X} is not an identity PID"),
            ));
        }
        let channel = self.channel.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is not connected",
            )
        })?;
        self.api.read_mode09(channel, pid, 1_500)
    }

    pub(crate) fn read_mode06(&mut self, test_id: u8) -> Result<Vec<Mode09Response>, J2534Failure> {
        let channel = self.channel.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is not connected",
            )
        })?;
        self.api.read_mode06(channel, test_id, 1_500)
    }

    pub(crate) fn read_standard_dtc(
        &mut self,
        service: StandardDtcService,
    ) -> Result<Vec<StandardDtcResponse>, J2534Failure> {
        let channel = self.channel.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is not connected",
            )
        })?;
        // One bounded, typed operation. For Clear this method calls the provider once;
        // neither the session nor the worker retries the state-changing Mode 04 request.
        self.api.read_standard_dtc(channel, service, 2_500)
    }

    pub(crate) fn read_oem_candidate(
        &mut self,
        request_id: u16,
        response_id: u16,
        request: OemCandidateRequestKind,
    ) -> Result<Vec<OemCandidateResponse>, J2534Failure> {
        if request_id > 0x7FF || response_id > 0x7FF || request_id == response_id {
            return Err(J2534Failure::new(
                WorkerErrorKind::MalformedResponse,
                "OEM candidate requires distinct exact 11-bit request and response IDs",
            ));
        }
        lognook_j2534_protocol::validate_oem_candidate_request_kind(&request)
            .map_err(|message| J2534Failure::new(WorkerErrorKind::MalformedResponse, message))?;
        let channel = self.channel.ok_or_else(|| {
            J2534Failure::new(
                WorkerErrorKind::ChannelFailed,
                "J2534 channel is not connected",
            )
        })?;
        if !is_standard_obd_flow_control_route(request_id, response_id) {
            let cached = self
                .oem_filters
                .iter()
                .position(|&(req, resp, _)| req == request_id && resp == response_id);
            if let Some(index) = cached {
                let entry = self.oem_filters.remove(index);
                self.oem_filters.push(entry);
            } else {
                while self.oem_filters.len() >= MAX_CACHED_OEM_FILTERS {
                    let oldest_filter = self.oem_filters[0].2;
                    self.api.stop_oem_filter(channel, oldest_filter)?;
                    self.oem_filters.remove(0);
                }
                let filter_id = self.api.start_oem_filter(channel, request_id, response_id)?;
                self.oem_filters.push((request_id, response_id, filter_id));
            }
        }
        self.api
            .read_oem_candidate(channel, request_id, response_id, request, 2_500)
    }

    pub(crate) fn shutdown(&mut self) {
        self.expected_ecu = None;
        self.subaru_ssm = false;
        self.initialized_ssm_ecus.clear();
        let medg = self.medg_keepalive_at.take().is_some();
        let can5_armed = std::mem::take(&mut self.medg_can5_armed);
        let periodic_active = std::mem::take(&mut self.medg_periodic_active);
        self.medg_transport = Medg981Transport::Polling;
        if let Some(channel) = self.channel.take() {
            if can5_armed
                && let Err(error) = self.api.read_medg981(channel, &MEDG_CAN5_STOP, 150)
            {
                eprintln!("MEDG9.8.1 CAN5 stop cleanup failed: {error}");
            }
            if periodic_active {
                let _ = self.api.read_medg981(channel, &[0x2A, 0x04], 150);
                let _ = self.api.read_medg981(channel, &[0x2C, 0x03], 150);
            }
            if medg && let Err(error) = self.api.read_medg981(channel, &[0x10, 1], 120) {
                eprintln!("MEDG9.8.1 session cleanup failed: {error}");
            }
            for (_, _, filter_id) in std::mem::take(&mut self.oem_filters) {
                if let Err(error) = self.api.stop_oem_filter(channel, filter_id) {
                    eprintln!("OpenPort OEM route filter cleanup failed: {error}");
                }
            }
            if let Some(can_channel) = self.can_channel.take()
                && let Err(error) = self.api.disconnect(can_channel)
            {
                eprintln!("OpenPort raw CAN channel cleanup failed: {error}");
            }
            if let Err(error) = self.api.disconnect(channel) {
                eprintln!("OpenPort channel cleanup failed: {error}");
            }
        } else {
            self.oem_filters.clear();
            if let Some(can_channel) = self.can_channel.take()
                && let Err(error) = self.api.disconnect(can_channel)
            {
                eprintln!("OpenPort raw CAN channel cleanup failed: {error}");
            }
        }
        if let Some(device) = self.device.take()
            && let Err(error) = self.api.close_device(device)
        {
            eprintln!("OpenPort provider cleanup failed: {error}");
        }
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

impl Drop for J2534Session {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::{J2534Session, PassThruApi};
    use crate::j2534::{J2534Failure, SubaruSsmExchange};
    use lognook_j2534_protocol::{
        J2534Identity, Medg981Read, Mode01Payload, Mode09Payload, Mode09Response, OemCandidatePayload,
        OemCandidateRequestKind, OemCandidateResponse, StandardDtcPayload, StandardDtcResponse,
        StandardDtcService, WorkerErrorKind,
    };
    use lognook_j2534_protocol::subaru_ssm::{build_ssm2_frame, parse_ssm2_frame};
    use std::sync::{Arc, Mutex};

    struct FakeApi {
        calls: Arc<Mutex<Vec<String>>>,
        fail_at: Option<&'static str>,
        multiple_page_zero_responders: bool,
        fail_mode09_once: bool,
        mode09_responders: Vec<String>,
    }

    impl FakeApi {
        fn record(&self, call: impl Into<String>) {
            self.calls.lock().unwrap().push(call.into());
        }

        fn fail(&self, point: &'static str) -> Result<(), J2534Failure> {
            if self.fail_at == Some(point) {
                Err(J2534Failure::new(
                    WorkerErrorKind::PassThruFailed,
                    format!("fixture failure at {point}"),
                ))
            } else {
                Ok(())
            }
        }

        fn response(pid: u8, has_more: bool, ecu_id: &str) -> Mode01Payload {
            Mode01Payload {
                ecu_id: ecu_id.into(),
                bytes: vec![0x41, pid, 0x00, 0x00, 0x00, u8::from(has_more)],
                latency_us: 1_000,
            }
        }
    }

    impl PassThruApi for FakeApi {
        fn read_medg981(&mut self, _channel: u32, request: &[u8], _timeout_ms: u32) -> Result<Vec<u8>, J2534Failure> {
            self.record(format!("medg:{}", super::hex_bytes(request)));
            match request {
                [0x10, sub] => Ok(vec![0x50, *sub]),
                [0x23, 0x14, 0, 1, 0, 0x8b, 14] if self.fail_at == Some("wrong_medg_strategy") => Ok(b"BA8A-14C204-XX".to_vec()),
                [0x23, 0x14, 0, 1, 0, 0x8b, 14] => Ok(b"BA8A-14C204-KE".to_vec()),
                [0x23, 0x14, 0, 0x80, 0x70, 0xa8, 4] => Err(J2534Failure::new(WorkerErrorKind::Timeout, "knock fixture timeout")),
                [0x23, 0x14, 0, 0x80, 0x71, 0xe4, 5] => Ok(vec![0x41, 0x60, 0, 0, 0x99]),
                _ => panic!("unexpected MEDG fixture request {request:?}"),
            }
        }

        fn open_device(&mut self) -> Result<u32, J2534Failure> {
            self.record("open");
            self.fail("open")?;
            Ok(1)
        }

        fn read_version(&mut self, _device: u32) -> Result<J2534Identity, J2534Failure> {
            self.record("version");
            self.fail("version")?;
            Ok(J2534Identity {
                firmware: "fixture".into(),
                dll_version: "1.0".into(),
                api_version: "04.04".into(),
            })
        }

        fn connect_iso15765(&mut self, _device: u32) -> Result<u32, J2534Failure> {
            self.record("connect");
            self.fail("connect")?;
            Ok(2)
        }

        fn connect_subaru_ssm(&mut self, _device: u32) -> Result<u32, J2534Failure> {
            self.record("connect_ssm");
            self.fail("connect_ssm")?;
            Ok(2)
        }

        fn start_obd_filter(&mut self, _channel: u32) -> Result<(), J2534Failure> {
            self.record("filter");
            self.fail("filter")
        }

        fn start_subaru_ssm_filter(&mut self, _channel: u32) -> Result<(), J2534Failure> {
            self.record("filter_ssm");
            self.fail("filter_ssm")
        }

        fn exchange_subaru_ssm(
            &mut self,
            _channel: u32,
            request_frame: &[u8],
            ecu_address: u8,
            tool_address: u8,
            _timeout_ms: u32,
        ) -> Result<SubaruSsmExchange, J2534Failure> {
            let request = parse_ssm2_frame(request_frame, tool_address, ecu_address)
                .map_err(|error| J2534Failure::new(WorkerErrorKind::MalformedResponse, error))?;
            match request.payload[0] {
                0xbf => self.record("ssm_exchange:BF"),
                0xa8 => self.record(format!("ssm_exchange:A8:{}", request.payload.len())),
                command => self.record(format!("ssm_exchange:{command:02X}")),
            }
            self.fail("ssm_exchange")?;
            let response_payload = match request.payload[0] {
                0xbf => vec![0xff, 0x01],
                0xa8 => {
                    let mut response = vec![0xe8];
                    for address in request.payload[2..].chunks_exact(3) {
                        let address = (u32::from(address[0]) << 16)
                            | (u32::from(address[1]) << 8)
                            | u32::from(address[2]);
                        response.push(match address {
                            0x000008 => 0x7d,
                            0x00001c => 0xb1,
                            _ => address as u8,
                        });
                    }
                    response
                }
                _ => unreachable!("the session only builds SSM read commands"),
            };
            Ok(SubaruSsmExchange {
                response_frame: build_ssm2_frame(tool_address, ecu_address, &response_payload)
                    .unwrap(),
                latency_us: 1_000,
            })
        }

        fn read_mode01(
            &mut self,
            _channel: u32,
            pid: u8,
            _timeout_ms: u32,
            expected_ecu: Option<u16>,
        ) -> Result<Vec<Mode01Payload>, J2534Failure> {
            self.record(match expected_ecu {
                Some(ecu) => format!("read:{pid:02X}:ecu={ecu:03X}"),
                None => format!("read:{pid:02X}"),
            });
            self.fail("read")?;
            if pid == 0x00 && self.multiple_page_zero_responders {
                return Ok(vec![
                    Self::response(0x00, true, "7E8"),
                    Self::response(0x00, true, "7E9"),
                ]);
            }
            Ok(vec![Self::response(pid, pid == 0x00, "7E8")])
        }

        fn read_mode09(
            &mut self,
            _channel: u32,
            pid: u8,
            timeout_ms: u32,
        ) -> Result<Vec<Mode09Response>, J2534Failure> {
            self.record(format!("read09:{pid:02X}:7DF:{timeout_ms}"));
            if self.fail_mode09_once {
                self.fail_mode09_once = false;
                return Err(J2534Failure::new(
                    WorkerErrorKind::NoResponse,
                    "fixture Mode 09 timeout",
                ));
            }
            self.fail("read_mode09")?;
            let bytes = match pid {
                0x02 => vec![0x49, 0x02, 0x01, b'1'],
                0x04 => [vec![0x49, 0x04, 0x01], b"CALIBRATIONID123".to_vec()].concat(),
                0x0A => [vec![0x49, 0x0A, 0x01], b"ECU NAME".to_vec()].concat(),
                _ => unreachable!("session validates Mode 09 PIDs"),
            };
            Ok(self
                .mode09_responders
                .iter()
                .map(|ecu_id| {
                    Mode09Response::Payload(Mode09Payload {
                        ecu_id: ecu_id.clone(),
                        bytes: bytes.clone(),
                        latency_us: 12_500,
                    })
                })
                .collect())
        }

        fn read_mode06(
            &mut self,
            _channel: u32,
            test_id: u8,
            timeout_ms: u32,
        ) -> Result<Vec<Mode09Response>, J2534Failure> {
            self.record(format!("read_mode06:{test_id:02X}:7DF:{timeout_ms}"));
            self.fail("read_mode06")?;
            Ok(vec![Mode09Response::Payload(Mode09Payload {
                ecu_id: "7E8".into(),
                bytes: vec![0x46, test_id, 0x80, 0, 0, 0],
                latency_us: 12_500,
            })])
        }

        fn read_standard_dtc(
            &mut self,
            _channel: u32,
            service: StandardDtcService,
            timeout_ms: u32,
        ) -> Result<Vec<StandardDtcResponse>, J2534Failure> {
            self.record(format!(
                "read_dtc:{:02X}:7DF:{timeout_ms}",
                service.request_byte()
            ));
            self.fail("read_standard_dtc")?;
            let bytes = match service {
                StandardDtcService::Stored => vec![0x43, 0x00, 0x00],
                StandardDtcService::Pending => vec![0x47, 0x00, 0x00],
                StandardDtcService::Permanent => vec![0x4A, 0x00, 0x00],
                StandardDtcService::Clear => vec![0x44],
            };
            Ok(self
                .mode09_responders
                .iter()
                .map(|ecu_id| {
                    StandardDtcResponse::Payload(StandardDtcPayload {
                        ecu_id: ecu_id.clone(),
                        bytes: bytes.clone(),
                        latency_us: 12_500,
                    })
                })
                .collect())
        }

        fn start_oem_filter(
            &mut self,
            _channel: u32,
            request_id: u16,
            response_id: u16,
        ) -> Result<u32, J2534Failure> {
            self.record(format!("start_oem_filter:{request_id:03X}->{response_id:03X}"));
            Ok(((request_id as u32) << 16) | response_id as u32)
        }

        fn stop_oem_filter(&mut self, _channel: u32, filter_id: u32) -> Result<(), J2534Failure> {
            self.record(format!(
                "stop_oem_filter:{:03X}->{:03X}",
                (filter_id >> 16) & 0x7FF,
                filter_id & 0x7FF
            ));
            Ok(())
        }

        fn read_oem_candidate(
            &mut self,
            _channel: u32,
            request_id: u16,
            response_id: u16,
            request: OemCandidateRequestKind,
            timeout_ms: u32,
        ) -> Result<Vec<OemCandidateResponse>, J2534Failure> {
            let (service, identifier) = match request {
                OemCandidateRequestKind::Mode21 { identifier } => (0x21, vec![identifier]),
                OemCandidateRequestKind::Mode22 { did } => {
                    (0x22, vec![(did >> 8) as u8, did as u8])
                }
                OemCandidateRequestKind::Mode22Batch { dids } => {
                    let mut bytes = Vec::with_capacity(dids.len() * 2);
                    for did in dids {
                        bytes.push((did >> 8) as u8);
                        bytes.push(did as u8);
                    }
                    (0x22, bytes)
                }
            };
            self.record(format!(
                "read_oem:{service:02X}:{}:{request_id:03X}->{response_id:03X}:{timeout_ms}",
                identifier
                    .iter()
                    .map(|byte| format!("{byte:02X}"))
                    .collect::<String>()
            ));
            self.fail("read_oem_candidate")?;
            let mut bytes = vec![service + 0x40];
            bytes.extend_from_slice(&identifier);
            bytes.push(0x2A);
            Ok(vec![OemCandidateResponse::Payload(OemCandidatePayload {
                response_id,
                bytes,
                latency_us: 12_500,
            })])
        }

        fn disconnect(&mut self, _channel: u32) -> Result<(), J2534Failure> {
            self.record("disconnect");
            Ok(())
        }

        fn close_device(&mut self, _device: u32) -> Result<(), J2534Failure> {
            self.record("close");
            Ok(())
        }
    }

    fn fake_api(fail_at: Option<&'static str>) -> (FakeApi, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            FakeApi {
                calls: calls.clone(),
                fail_at,
                multiple_page_zero_responders: false,
                fail_mode09_once: false,
                mode09_responders: vec!["7E8".into()],
            },
            calls,
        )
    }

    #[test]
    fn medg_app_key_level_a_matches_rom_verified_vectors() {
        for (seed, expected) in [
            (0x00_0000, 0x84_5C0E),
            (0x12_3456, 0x43_5873),
            (0xAB_CDEF, 0xCB_5C59),
            (0xFF_FFFF, 0xEF_A1D7),
        ] {
            assert_eq!(super::app_key_level_a(seed), expected, "seed=0x{seed:06X}");
        }
    }

    #[test]
    fn medg_connection_restores_default_and_recovers_from_transient_timeout() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        assert!(session.read_medg981(Medg981Read::Ignition).is_err());
        let (_id, transport) = session.connect_medg981_with_progress(false, &mut |_| {}).unwrap();
        assert_eq!(transport, lognook_j2534_protocol::Medg981Transport::Polling);
        assert_eq!(session.read_medg981(Medg981Read::Knock).unwrap_err().kind, WorkerErrorKind::Timeout);
        // Transient timeout must not permanently lock out subsequent reads.
        assert_eq!(session.read_medg981(Medg981Read::Knock).unwrap_err().kind, WorkerErrorKind::Timeout);
        assert_eq!(session.read_medg981(Medg981Read::Ignition).unwrap(), [0x41, 0x60, 0, 0]);
        drop(session);
        let calls = calls.lock().unwrap();
        assert_eq!(
            &calls[4..],
            [
                "medg:1003",
                "medg:23140001008B0E",
                "medg:2314008070A804",
                "medg:2314008070A804",
                "medg:2314008071E405",
                "medg:1001",
                "disconnect",
                "close"
            ]
        );
    }

    #[test]
    fn medg_strategy_mismatch_restores_default_on_connect_failure() {
        let (api, calls) = fake_api(Some("wrong_medg_strategy"));
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        assert!(session.connect_medg981_with_progress(false, &mut |_| {}).unwrap_err().message.contains("strategy"));
        drop(session);
        let calls = calls.lock().unwrap();
        assert_eq!(&calls[4..], ["medg:1003", "medg:23140001008B0E", "medg:1001", "disconnect", "close"]);
    }

    #[test]
    fn medg_periodic_2a_and_opt_in_can5_negotiate_stream_and_clean_up() {
        use lognook_j2534_protocol::{Medg981CanFrame, Medg981Transport};
        use std::collections::VecDeque;

        struct StreamingMedgApi {
            calls: Arc<Mutex<Vec<String>>>,
            require_2c_unlock: bool,
            unlocked: bool,
            can_batches: VecDeque<Vec<Medg981CanFrame>>,
        }

        impl StreamingMedgApi {
            fn record(&self, call: impl Into<String>) {
                self.calls.lock().unwrap().push(call.into());
            }
        }

        impl PassThruApi for StreamingMedgApi {
            fn open_device(&mut self) -> Result<u32, J2534Failure> { Ok(1) }
            fn read_version(&mut self, _: u32) -> Result<J2534Identity, J2534Failure> {
                Ok(J2534Identity { firmware: "1.17".into(), dll_version: "1.02".into(), api_version: "04.04".into() })
            }
            fn connect_iso15765(&mut self, _: u32) -> Result<u32, J2534Failure> { Ok(10) }
            fn connect_can_500k(&mut self, _: u32) -> Result<u32, J2534Failure> { self.record("connect_can"); Ok(20) }
            fn start_obd_filter(&mut self, _: u32) -> Result<(), J2534Failure> { Ok(()) }
            fn start_can_6a0_filter(&mut self, _: u32) -> Result<(), J2534Failure> { self.record("filter_can_6a0"); Ok(()) }
            fn read_can_6a0_frames(&mut self, _: u32, _: usize, _: u32) -> Result<Vec<Medg981CanFrame>, J2534Failure> {
                Ok(self.can_batches.pop_front().unwrap_or_default())
            }
            fn read_medg981(&mut self, _: u32, req: &[u8], _: u32) -> Result<Vec<u8>, J2534Failure> {
                self.record(format!("medg:{}", super::hex_bytes(req)));
                match req {
                    [0x10, sub] => Ok(vec![0x50, *sub]),
                    [0x23, 0x14, 0, 1, 0, 0x8B, 14] => Ok(b"BA8A-14C204-KE".to_vec()),
                    [0x23, 0x14, 0, 0x80, 0xBE, 0x60, 0x10] => {
                        let mut bld1 = b"BLD1".to_vec();
                        bld1.extend_from_slice(&0x0000_007F_u32.to_be_bytes());
                        bld1.extend_from_slice(&[0x37, 0xD6, 0x8C, 0x84, 0x22, 0x38, 0x61, 0x40]);
                        Ok(bld1)
                    }
                    [0x27, 0x03] => Ok(vec![0x67, 0x03, 0x12, 0x34, 0x56]),
                    [0x27, 0x04, 0x43, 0x58, 0x73] => {
                        self.unlocked = true;
                        Ok(vec![0x67, 0x04])
                    }
                    [0x2C, 0x03] => Ok(vec![0x6C, 0x03]),
                    [0x2C, 0x02, ..] => {
                        assert_eq!(req.len(), 10, "0x2C 02 must be strictly 1 segment = 10 bytes");
                        let addr = u32::from_be_bytes([req[5], req[6], req[7], req[8]]);
                        assert!(addr <= 0x0080_A457, "0x2C address must stay <= 0x0080A457");
                        if self.require_2c_unlock && !self.unlocked {
                            return Err(J2534Failure::new(
                                WorkerErrorKind::NoResponse,
                                "MEDG ECU rejected service 2C with NRC 33",
                            ));
                        }
                        Ok(vec![0x6C, 0x02, req[2], req[3]])
                    }
                    [0x2A, ..] => Ok(vec![0x6A]),
                    [0x3D, ..] => Ok(vec![0x7D]),
                    [0x3E, 0x00] => Ok(Vec::new()),
                    _ => panic!("unexpected request: {req:02X?}"),
                }
            }
            fn read_mode01(&mut self, _: u32, _: u8, _: u32, _: Option<u16>) -> Result<Vec<Mode01Payload>, J2534Failure> { unreachable!() }
            fn read_mode06(&mut self, _: u32, _: u8, _: u32) -> Result<Vec<Mode09Response>, J2534Failure> { unreachable!() }
            fn read_mode09(&mut self, _: u32, _: u8, _: u32) -> Result<Vec<Mode09Response>, J2534Failure> { unreachable!() }
            fn read_standard_dtc(&mut self, _: u32, _: StandardDtcService, _: u32) -> Result<Vec<StandardDtcResponse>, J2534Failure> { unreachable!() }
            fn read_oem_candidate(&mut self, _: u32, _: u16, _: u16, _: OemCandidateRequestKind, _: u32) -> Result<Vec<OemCandidateResponse>, J2534Failure> { unreachable!() }
            fn disconnect(&mut self, ch: u32) -> Result<(), J2534Failure> { self.record(format!("disconnect:{ch}")); Ok(()) }
            fn close_device(&mut self, _: u32) -> Result<(), J2534Failure> { self.record("close"); Ok(()) }
        }

        // 1. Default read-only 0x2C+0x2A with NRC 33 -> 0x27 auto-unlock retry (zero 0x3D writes!)
        let calls = Arc::new(Mutex::new(Vec::new()));
        let api = StreamingMedgApi {
            calls: calls.clone(),
            require_2c_unlock: true,
            unlocked: false,
            can_batches: VecDeque::from([
                vec![Medg981CanFrame { arb_id: 0x6A0, data: vec![0x00, 0x44, 0x48, 0x00, 0x00, 1, 0, 0] }],
                vec![Medg981CanFrame { arb_id: 0x6A1, data: vec![0x01, 0xC0, 0x20, 0x00, 0x00, 0, 0] }],
            ]),
        };
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        let (_, transport) = session.connect_medg981_with_progress(false, &mut |_| {}).unwrap();
        assert_eq!(transport, Medg981Transport::Periodic2a);
        let (drain_transport, frames) = session.drain_medg981(20).unwrap();
        assert_eq!(drain_transport, Medg981Transport::Periodic2a);
        assert_eq!(frames.len(), 1);
        drop(session);
        let log = calls.lock().unwrap();
        assert!(log.iter().all(|c| !c.starts_with("medg:3D")), "default mode must never send 0x3D writes");
        assert!(log.contains(&"medg:2704435873".to_string()));
        assert!(log.contains(&"medg:2A03000102030405060708090A0B0C0D0E".to_string()));
        assert!(log.ends_with(&[
            "medg:2A04".to_string(),
            "medg:2C03".to_string(),
            "medg:1001".to_string(),
            "disconnect:20".to_string(),
            "disconnect:10".to_string(),
            "close".to_string(),
        ]));

        // 2. Opt-in CAN5: BLD1 check, 0x27 unlock, 0x3D arm, 5-frame burst verify, clean zero-clear stop.
        let calls = Arc::new(Mutex::new(Vec::new()));
        let burst = (0..5_u32)
            .map(|i| Medg981CanFrame {
                arb_id: 0x6A0 + i,
                data: vec![0x42, 0, 0, 0, 0, 0, 0, 0],
            })
            .collect::<Vec<_>>();
        let api = StreamingMedgApi {
            calls: calls.clone(),
            require_2c_unlock: false,
            unlocked: false,
            can_batches: VecDeque::from([burst.clone(), burst]),
        };
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        let (_, transport) = session.connect_medg981_with_progress(true, &mut |_| {}).unwrap();
        assert_eq!(transport, Medg981Transport::Can5);
        let (drain_transport, frames) = session.drain_medg981(20).unwrap();
        assert_eq!(drain_transport, Medg981Transport::Can5);
        assert_eq!(frames.len(), 5);
        drop(session);
        let log = calls.lock().unwrap();
        assert!(log.contains(&"medg:3D240080BE70000843414E3500000258".to_string()));
        assert!(log.ends_with(&[
            "medg:3D240080BE7000080000000000000000".to_string(),
            "medg:1001".to_string(),
            "disconnect:20".to_string(),
            "disconnect:10".to_string(),
            "close".to_string(),
        ]));
    }

    #[test]
    fn subaru_ssm_connect_reads_selected_addresses_and_initializes_each_ecu_once() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        let mut progress = Vec::new();
        let identity = session
            .connect_subaru_ssm_with_progress(&mut |stage| progress.push(stage.to_owned()))
            .unwrap();
        assert_eq!(identity.api_version, "04.04");
        assert_eq!(progress, ["version_read", "channel_connect", "filter_setup"]);

        let candidate = format!("subaru-candidate_{}", "a".repeat(64));
        let first = session
            .read_subaru_ssm_addresses(
                std::slice::from_ref(&candidate),
                "SUBARU_OEM_40_01B_ABCD1234",
                &"a".repeat(64),
                0x10,
                0xf0,
                &[0x000008, 0x00001c],
            )
            .unwrap();
        let second = session
            .read_subaru_ssm_addresses(
                &[candidate],
                "SUBARU_OEM_40_01B_ABCD1234",
                &"a".repeat(64),
                0x10,
                0xf0,
                &[0x000008],
            )
            .unwrap();
        assert_eq!(first.values, [0x7d, 0xb1]);
        assert_eq!(first.addresses, [0x000008, 0x00001c]);
        assert!(first.init_frame.is_some());
        assert_eq!(first.read_frames.len(), 1);
        assert!(second.init_frame.is_none());
        assert_eq!(second.values, [0x7d]);

        let calls = calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|call| *call == "ssm_exchange:BF").count(), 1);
        assert_eq!(calls.iter().filter(|call| call.starts_with("ssm_exchange:A8:")).count(), 2);
        assert!(calls.iter().all(|call| !call.contains("B0") && !call.contains("B8")));
    }

    #[test]
    fn mode06_requires_a_connected_channel_and_sends_one_bounded_read() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        assert!(session.read_mode06(0x35).is_err());
        assert_eq!(*calls.lock().unwrap(), ["open"]);
        session.connect().unwrap();
        let responses = session.read_mode06(0x35).unwrap();
        assert!(
            matches!(&responses[0], Mode09Response::Payload(payload) if payload.bytes[0..2] == [0x46, 0x35])
        );
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.starts_with("read_mode06:"))
                .cloned()
                .collect::<Vec<_>>(),
            ["read_mode06:35:7DF:1500"]
        );
    }

    #[test]
    fn channel_setup_failure_disconnects_then_closes_the_provider() {
        let (api, calls) = fake_api(Some("filter"));
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        assert!(session.connect().is_err());
        drop(session);
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "open",
                "version",
                "connect",
                "filter",
                "disconnect",
                "close"
            ]
        );
    }

    #[test]
    fn channel_connect_failure_closes_the_provider() {
        let (api, calls) = fake_api(Some("connect"));
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        assert!(session.connect().is_err());
        drop(session);
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["open", "version", "connect", "close"]
        );
    }

    #[test]
    fn supported_pid_discovery_follows_only_reported_continuation_pages() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();
        let responses = session.discover_mode01().unwrap();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0].bytes[1], 0x00);
        assert_eq!(responses[1].bytes[1], 0x20);
        let reads: Vec<_> = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.starts_with("read:"))
            .cloned()
            .collect();
        assert_eq!(reads, vec!["read:00", "read:20"]);
    }

    #[test]
    fn multiple_responders_stop_supported_pid_discovery_at_the_first_page() {
        let (mut api, calls) = fake_api(None);
        api.multiple_page_zero_responders = true;
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();
        let responses = session.discover_mode01().unwrap();
        assert_eq!(
            responses
                .iter()
                .map(|sample| sample.ecu_id.as_str())
                .collect::<Vec<_>>(),
            vec!["7E8", "7E9"]
        );
        let reads: Vec<_> = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.starts_with("read:"))
            .cloned()
            .collect();
        assert_eq!(reads, vec!["read:00"]);
    }

    #[test]
    fn physical_live_route_requires_a_unique_discovered_ecu() {
        for multiple in [false, true] {
            let (mut api, calls) = fake_api(None);
            api.multiple_page_zero_responders = multiple;
            let mut session = J2534Session::open(Box::new(api)).unwrap();
            session.connect().unwrap();
            session.discover_mode01().unwrap();
            session.read_mode01(0x0C).unwrap();
            assert_eq!(
                calls.lock().unwrap().last().unwrap(),
                if multiple {
                    "read:0C"
                } else {
                    "read:0C:ecu=7E8"
                }
            );
        }
    }

    #[test]
    fn mode09_uses_the_functional_standard_route_and_keeps_all_responders() {
        let (mut api, calls) = fake_api(None);
        api.mode09_responders = vec!["7E8".into(), "7E9".into()];
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();

        for (pid, expected_len) in [(0x02, 4), (0x04, 19), (0x0A, 11)] {
            let responses = session.read_mode09(pid).unwrap();
            assert_eq!(
                responses
                    .iter()
                    .map(|response| match response {
                        Mode09Response::Payload(payload) => payload.ecu_id.as_str(),
                        _ => panic!("fixture returned an unexpected Mode 09 response"),
                    })
                    .collect::<Vec<_>>(),
                ["7E8", "7E9"]
            );
            assert!(responses.iter().all(|response| match response {
                Mode09Response::Payload(payload) => {
                    payload.bytes[0..2] == [0x49, pid]
                        && payload.bytes.len() == expected_len
                        && payload.latency_us == 12_500
                }
                _ => false,
            }));
        }
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.starts_with("read09:"))
                .cloned()
                .collect::<Vec<_>>(),
            [
                "read09:02:7DF:1500",
                "read09:04:7DF:1500",
                "read09:0A:7DF:1500"
            ]
        );
    }

    #[test]
    fn mode09_failure_does_not_block_the_next_identity_query_or_send_other_pids() {
        let (mut api, calls) = fake_api(None);
        api.fail_mode09_once = true;
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();

        assert_eq!(
            session.read_mode09(0x02).unwrap_err().kind,
            WorkerErrorKind::NoResponse
        );
        let calibration = session.read_mode09(0x04).unwrap();
        assert!(matches!(
            &calibration[0],
            Mode09Response::Payload(payload) if payload.bytes[1] == 0x04
        ));
        assert!(session.read_mode09(0x03).is_err());
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.starts_with("read09:"))
                .cloned()
                .collect::<Vec<_>>(),
            ["read09:02:7DF:1500", "read09:04:7DF:1500"]
        );
    }

    #[test]
    fn standard_dtc_requests_keep_each_responder_and_clear_is_one_typed_call() {
        let (mut api, calls) = fake_api(None);
        api.mode09_responders = vec!["7E8".into(), "7E9".into()];
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();

        for (service, response_service) in [
            (StandardDtcService::Stored, 0x43),
            (StandardDtcService::Pending, 0x47),
            (StandardDtcService::Permanent, 0x4A),
            (StandardDtcService::Clear, 0x44),
        ] {
            let responses = session.read_standard_dtc(service).unwrap();
            assert_eq!(responses.len(), 2);
            assert!(
                responses
                    .iter()
                    .enumerate()
                    .all(|(index, response)| matches!(
                        response,
                        StandardDtcResponse::Payload(payload)
                            if payload.ecu_id == ["7E8", "7E9"][index]
                                && payload.bytes.first() == Some(&response_service)
                    ))
            );
        }
        let reads = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.starts_with("read_dtc:"))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            reads,
            [
                "read_dtc:03:7DF:2500",
                "read_dtc:07:7DF:2500",
                "read_dtc:0A:7DF:2500",
                "read_dtc:04:7DF:2500"
            ]
        );
    }

    #[test]
    fn oem_mode21_and_mode22_are_single_typed_calls_with_exact_routes() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();

        for (request, expected) in [
            (
                OemCandidateRequestKind::Mode21 { identifier: 0x2A },
                "read_oem:21:2A:7E0->7E8:2500",
            ),
            (
                OemCandidateRequestKind::Mode22 { did: 0x1234 },
                "read_oem:22:1234:710->718:2500",
            ),
        ] {
            let (request_id, response_id) = if expected.contains("7E0") {
                (0x7E0, 0x7E8)
            } else {
                (0x710, 0x718)
            };
            let responses = session
                .read_oem_candidate(request_id, response_id, request)
                .unwrap();
            assert!(matches!(
                responses.as_slice(),
                [OemCandidateResponse::Payload(payload)]
                    if payload.response_id == response_id
                        && payload.bytes.first().is_some_and(|service| *service == 0x61 || *service == 0x62)
            ));
            assert_eq!(calls.lock().unwrap().last().unwrap(), expected);
        }
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.starts_with("read_oem:"))
                .count(),
            2
        );
    }

    #[test]
    fn oem_filter_cache_installs_once_evicts_lru_and_stops_on_shutdown() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();
        calls.lock().unwrap().clear();

        for _ in 0..3 {
            session
                .read_oem_candidate(
                    0x710,
                    0x718,
                    OemCandidateRequestKind::Mode22 { did: 0x1234 },
                )
                .unwrap();
        }
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| *call == "start_oem_filter:710->718")
                .count(),
            1
        );
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| !call.starts_with("stop_oem_filter:"))
        );

        session
            .read_oem_candidate(
                0x720,
                0x728,
                OemCandidateRequestKind::Mode22 { did: 0x1234 },
            )
            .unwrap();
        session
            .read_oem_candidate(
                0x730,
                0x738,
                OemCandidateRequestKind::Mode22 { did: 0x1234 },
            )
            .unwrap();
        let filter_calls: Vec<_> = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.starts_with("start_oem_filter:") || call.starts_with("stop_oem_filter:"))
            .cloned()
            .collect();
        assert_eq!(
            filter_calls,
            [
                "start_oem_filter:710->718",
                "start_oem_filter:720->728",
                "stop_oem_filter:710->718",
                "start_oem_filter:730->738",
            ]
        );

        calls.lock().unwrap().clear();
        drop(session);
        let cleanup = calls.lock().unwrap();
        let stop_720 = cleanup
            .iter()
            .position(|call| call == "stop_oem_filter:720->728")
            .expect("cached 720 filter stopped");
        let stop_730 = cleanup
            .iter()
            .position(|call| call == "stop_oem_filter:730->738")
            .expect("cached 730 filter stopped");
        let disconnect = cleanup
            .iter()
            .position(|call| call == "disconnect")
            .expect("channel disconnected");
        assert!(stop_720 < disconnect && stop_730 < disconnect);
        assert!(cleanup.iter().all(|call| !call.starts_with("start_oem_filter:")));
    }

    #[test]
    fn invalid_oem_route_is_rejected_before_the_provider_call() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();

        assert!(
            session
                .read_oem_candidate(
                    0x7E8,
                    0x7E8,
                    OemCandidateRequestKind::Mode21 { identifier: 1 },
                )
                .is_err()
        );
        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| !call.starts_with("read_oem:"))
        );
    }

    #[test]
    fn functional_mode09_read_does_not_change_the_discovered_mode01_route() {
        let (api, calls) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();
        session.discover_mode01().unwrap();

        session.read_mode09(0x02).unwrap();
        session.read_mode01(0x0C).unwrap();

        assert_eq!(calls.lock().unwrap().last().unwrap(), "read:0C:ecu=7E8");
    }

    #[test]
    fn mode01_batch_reads_groups_and_aborts_early_on_fatal_transport_error() {
        let (api, _) = fake_api(None);
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();
        let results = session.read_mode01_batch(&[vec![0x0C], vec![0x0D]]).unwrap();
        assert_eq!(results.len(), 2);

        let (api, calls) = fake_api(Some("read"));
        let mut session = J2534Session::open(Box::new(api)).unwrap();
        session.connect().unwrap();
        calls.lock().unwrap().clear();
        let error = session
            .read_mode01_batch(&[vec![0x0C], vec![0x0D], vec![0x05]])
            .unwrap_err();
        assert_eq!(error.kind, WorkerErrorKind::PassThruFailed);
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.starts_with("read:"))
                .count(),
            1,
            "fatal transport failure must abort remaining batch groups immediately"
        );
    }
    #[test]
    fn connect_progress_tracks_actual_calls_and_stops_at_failure() {
        for fail_at in [None, Some("version"), Some("connect"), Some("filter")] {
            let (api, calls) = fake_api(fail_at);
            let mut session = J2534Session::open(Box::new(api)).unwrap();
            let mut stages = Vec::new();
            let result = session.connect_with_progress(&mut |stage| stages.push(stage.to_owned()));
            assert_eq!(result.is_err(), fail_at.is_some());
            let expected = match fail_at {
                Some("version") => vec!["version_read"],
                Some("connect") => vec!["version_read", "channel_connect"],
                _ => vec!["version_read", "channel_connect", "filter_setup"],
            };
            assert_eq!(stages, expected);
            assert_eq!(calls.lock().unwrap().len(), stages.len() + 1);
        }
    }
}
