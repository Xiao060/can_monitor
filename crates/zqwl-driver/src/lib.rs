pub mod ai_bridge;
pub mod local_api;
pub mod plotting;
pub mod proto_hub;
pub mod protocol;
pub mod replay;
pub mod session;
pub mod transport;

pub use ai_bridge::{AiBusSummaryDto, CanSessionHandle};
pub use local_api::{
    DEFAULT_LOCAL_API_PORT, LocalApiClient, LocalApiHealth, LocalApiInfo, LocalApiServer,
};
pub use plotting::{PlotSeriesDataDto, PlotSeriesDef, PlotSnapshotDto, PlotSource, PlotStore};
pub use proto_hub::{ProtoHub, RelayConfigDto, TesterPresentStatusDto};
pub use protocol::{CFG_FRAME_LEN, ConfigResponse, ProtocolError, StreamDecoder, WireEvent};
pub use replay::{ReplayEngine, ReplayStatusDto};
pub use session::{
    BaudDetectResult, BusLoadSample, CanSession, ChannelLiveStatus, DataRule, DeviceEntry,
    HwFilterConfigDto, PeriodicTxTask, SendFrameRequest, SessionReader, SessionStatusDto,
    StartChannelsRequest, StatsSnapshotDto, TriggerRule,
};
pub use transport::{DiscoveredDevice, DriverError, ZqwlPort, scan_zqwl_devices};
