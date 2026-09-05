//! grpc_transport 单元测试（自 grpc_transport.rs 内嵌 mod tests 平移，第十七拆）。

use super::*;
use crate::distributed::types::NodeAddr;

mod tests {
    use super::*;
    use crate::distributed::types::NodeAddr;

    #[test]
    fn grpc_frame_roundtrip() {
        let data = b"hello world";
        let frame = encode_grpc_frame(data);
        let decoded = decode_grpc_frame(&frame).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn grpc_frame_empty() {
        let frame = encode_grpc_frame(b"");
        let decoded = decode_grpc_frame(&frame).unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn grpc_frame_short() {
        assert!(decode_grpc_frame(&[]).is_err());
        assert!(decode_grpc_frame(&[0, 0, 0, 0]).is_err());
    }

    #[test]
    fn grpc_transport_creation() {
        let config = ClusterConfig::three_node(
            1,
            vec![
                NodeAddr {
                    id: NodeId::new(1),
                    rpc_addr: "127.0.0.1:18001".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
                NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:18002".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
            ],
        );
        let transport = GrpcTransport::new(&config);

        assert_eq!(transport.peer_addrs.len(), 1);
        assert!(transport.peer_addrs.contains_key(&NodeId::new(2)));
    }

    #[test]
    fn grpc_path_constants() {
        assert_eq!(PATH_APPEND_ENTRIES, "/pksdb.raft.RaftService/AppendEntries");
        assert_eq!(PATH_REQUEST_VOTE, "/pksdb.raft.RaftService/RequestVote");
        assert_eq!(
            PATH_INSTALL_SNAPSHOT,
            "/pksdb.raft.RaftService/InstallSnapshot"
        );
    }
}
