use super::{download, manifest};
use reqwest::Client;

#[tokio::test]
async fn peer_only_denies_manifest_and_file_without_writing() {
    crate::tests::PEER_ONLY
        .scope((), async {
            let dir = tempfile::tempdir().unwrap();
            let client = Client::new();
            assert_eq!(
                manifest(&client, Some(1)).await.unwrap_err(),
                "请通过元数据服务访问来源"
            );
            assert_eq!(
                download(&client, String::new(), dir.path(), 1, "")
                    .await
                    .unwrap_err(),
                "请通过元数据服务访问来源"
            );
            assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        })
        .await;
}
