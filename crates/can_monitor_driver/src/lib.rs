pub mod ai_bridge;
pub mod h7tool;
pub mod local_api;
pub mod pcan_win;
pub mod plotting;
pub mod proto_hub;
pub mod protocol;
pub mod seed_key;
pub mod session;
pub mod socketcan;
pub mod tosun_hid;
pub mod transport;
pub mod tsmaster;

pub use ai_bridge::{AiBusSummaryDto, CanSessionHandle};
pub use h7tool::{H7TOOL_PREFIX, H7ToolDevice, H7ToolDeviceInfo, H7ToolEvent, scan_h7tool_devices};
pub use local_api::{
    DEFAULT_LOCAL_API_PORT, LocalApiClient, LocalApiHealth, LocalApiInfo, LocalApiServer,
};
pub use pcan_win::{PCAN_PREFIX, PcanDeviceInfo, scan_pcan_devices};
pub use plotting::{PlotSeriesDataDto, PlotSeriesDef, PlotSnapshotDto, PlotSource, PlotStore};
pub use proto_hub::{ProtoHub, RelayConfigDto, TesterPresentStatusDto};
pub use protocol::{CFG_FRAME_LEN, ConfigResponse, ProtocolError, StreamDecoder, WireEvent};
pub use seed_key::resolve_security_key;
pub use session::{
    BaudDetectResult, BusLoadSample, CanSession, ChannelLiveStatus, DataRule, DeviceEntry,
    HwFilterConfigDto, MAX_CHANNELS, PeriodicTxTask, SendFrameRequest, SessionReader,
    SessionStatusDto, StartChannelsRequest, StatsSnapshotDto, TriggerRule,
};
pub use socketcan::{SOCKETCAN_PREFIX, SocketCanDeviceInfo, scan_socketcan_devices};
pub use tsmaster::{TSMASTER_PREFIX, TsMasterDevice, TsMasterDeviceInfo, scan_tsmaster_devices};
pub use transport::{DiscoveredDevice, DriverError, ZqwlPort, scan_zqwl_devices};
