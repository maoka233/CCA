//! Apply the completed account's Gemini/project settings only when the user switches to it.
use super::state;
use crate::{
    core::ProfileRecord,
    native_files::{self, Edit},
    providers::antigravity_state::AntigravityCredentialBundle,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};
const KEYS: [&str; 4] = [
    "antigravityUnifiedStateSync.oauthToken",
    "antigravityUnifiedStateSync.userStatus",
    "antigravityUnifiedStateSync.modelCredits",
    "antigravity.profileUrl",
];

pub struct DbSnapshot {
    path: PathBuf,
    values: Vec<(String, rusqlite::types::Value)>,
}
impl DbSnapshot {
    pub fn capture(app_root: &Path) -> Result<Self, String> {
        let path = app_root.join("User/globalStorage/state.vscdb");
        let conn = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|_| "无法快照 Antigravity 登录数据库")?;
        conn.busy_timeout(std::time::Duration::from_secs(2))
            .map_err(|_| "无法配置登录数据库读取")?;
        let mut q = conn
            .prepare("select key,value from ItemTable where key in (?1,?2,?3,?4) order by key")
            .map_err(|_| "登录数据库格式不可识别")?;
        let values = q
            .query_map(KEYS, |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|_| "无法读取登录数据库")?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "无法读取登录数据库值")?;
        Ok(Self { path, values })
    }
    pub fn restore(&self) -> Result<(), String> {
        let mut conn =
            rusqlite::Connection::open(&self.path).map_err(|_| "无法打开登录数据库以回滚")?;
        conn.busy_timeout(std::time::Duration::from_secs(2))
            .map_err(|_| "无法配置登录数据库回滚")?;
        let tx = conn.transaction().map_err(|_| "无法启动登录数据库回滚")?;
        tx.execute("delete from ItemTable where key in (?1,?2,?3,?4)", KEYS)
            .map_err(|_| "无法回滚登录数据库新值")?;
        for (key, value) in &self.values {
            tx.execute(
                "insert into ItemTable(key,value) values(?1,?2)",
                rusqlite::params![key, value],
            )
            .map_err(|_| "无法恢复登录数据库原值")?;
        }
        tx.commit().map_err(|_| "无法提交登录数据库回滚".into())
    }
}
pub struct ExtraFiles {
    edits: Vec<Edit>,
    applied: bool,
    committed: bool,
}
impl ExtraFiles {
    pub fn prepare(
        profile: &ProfileRecord,
        bundle: &AntigravityCredentialBundle,
        app_root: &Path,
        home: &Path,
    ) -> Result<Self, String> {
        let mut edits = vec![];
        if let Some(policy) = profile.connection.get("native_project_policy") {
            let encoded = bundle
                .native_credential_b64
                .as_deref()
                .ok_or("新账号缺少后台认证凭据")?;
            let bytes = STANDARD
                .decode(encoded)
                .map_err(|_| "后台认证凭据编码无效")?;
            let native: Value =
                serde_json::from_slice(&bytes).map_err(|_| "后台认证凭据格式无效")?;
            let token = native.get("token").ok_or("后台认证凭据缺少 token")?;
            if state::text(token, "access_token").is_none() {
                return Err("后台认证凭据不完整".into());
            }
            let mut oauth = token.clone();
            oauth["expiry_date"] = json!(state::expiry(token)? * 1000);
            for (name, value) in [
                ("oauth_creds.json", oauth),
                (
                    "google_accounts.json",
                    json!({"active":bundle.email,"old":[]}),
                ),
                ("jetski-standalone-oauth-token", native),
            ] {
                let path = home.join(".gemini").join(name);
                let before = native_files::read(&path)?;
                edits.push(Edit {
                    path,
                    before,
                    after: Some(serde_json::to_vec_pretty(&value).map_err(|_| "凭据序列化失败")?),
                });
            }
            let path = app_root.join("User/settings.json");
            let before = native_files::read(&path)?;
            let mut settings = native_files::json(before.as_deref())?;
            let map = settings
                .as_object_mut()
                .ok_or("Antigravity 用户设置格式无效")?;
            for key in ["enterpriseGcpProjectId", "enterpriseGcpProjectRegion"] {
                map.remove(key);
                if policy == "gcp" {
                    if let Some(value) = profile.connection.get(key).filter(|s| !s.is_empty()) {
                        map.insert(key.into(), json!(value));
                    }
                }
            }
            if policy == "gcp" && map.get("enterpriseGcpProjectId").is_none() {
                return Err("企业账号缺少已确认的 GCP 项目，未切换".into());
            }
            if !matches!(policy.as_str(), "consumer" | "gcp") {
                return Err("未知的账号项目类型".into());
            }
            let after = serde_json::to_vec_pretty(&settings).map_err(|_| "设置序列化失败")?;
            if native_files::json(before.as_deref())? != settings {
                edits.push(Edit {
                    path,
                    before,
                    after: Some(after),
                });
            }
        }
        Ok(Self {
            edits,
            applied: false,
            committed: false,
        })
    }
    pub fn apply(&mut self) -> Result<(), String> {
        native_files::commit(&self.edits)?;
        self.applied = true;
        Ok(())
    }
    pub fn rollback(&mut self) -> Result<(), String> {
        if !self.applied || self.committed {
            return Ok(());
        }
        let reverse: Vec<_> = self
            .edits
            .iter()
            .rev()
            .map(|e| Edit {
                path: e.path.clone(),
                before: e.after.clone(),
                after: e.before.clone(),
            })
            .collect();
        native_files::commit(&reverse)?;
        self.applied = false;
        Ok(())
    }
    pub fn finish_error(&mut self, error: impl Into<String>) -> String {
        let error = error.into();
        match self.rollback() {
            Ok(()) => error,
            Err(e) => format!("{error}；Gemini/项目配置回滚未完成：{e}"),
        }
    }
    pub fn commit(&mut self) {
        self.committed = true;
    }
}
impl Drop for ExtraFiles {
    fn drop(&mut self) {
        let _ = self.rollback();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::{ProfileKind, ProfileRepository},
        native_test_support::TestPlatform,
    };
    use std::collections::BTreeMap;
    fn data() -> (ProfileRecord, AntigravityCredentialBundle) {
        let token = json!({"access_token":"synthetic","refresh_token":"synthetic-r","expiry":"2030-01-01T00:00:00Z"});
        let bundle = state::bundle(
            &json!({"email":"a@example.invalid"}),
            &json!({}),
            &token,
            None,
        )
        .unwrap();
        let p = ProfileRecord {
            id: "ag-a".into(),
            service: "antigravity".into(),
            name: "A".into(),
            kind: ProfileKind::Account,
            account: None,
            secret_ref: Some("ag-a".into()),
            connection: BTreeMap::from([("native_project_policy".into(), "consumer".into())]),
        };
        (p, bundle)
    }
    #[test]
    fn extra_files_apply_only_at_switch_and_rollback_restores_original_bytes() {
        let p = TestPlatform::new();
        let home = p.root.join("home");
        let app = p.root.join("ag");
        p.write("home/.gemini/oauth_creds.json", b"old credential");
        p.write(
            "ag/User/settings.json",
            br#"{"theme":"keep","enterpriseGcpProjectId":"old"}"#,
        );
        let (profile, bundle) = data();
        let mut extras = ExtraFiles::prepare(&profile, &bundle, &app, &home).unwrap();
        assert_eq!(
            fs::read(home.join(".gemini/oauth_creds.json")).unwrap(),
            b"old credential"
        );
        extras.apply().unwrap();
        let settings: Value =
            serde_json::from_slice(&fs::read(app.join("User/settings.json")).unwrap()).unwrap();
        assert_eq!(settings["theme"], "keep");
        assert!(settings.get("enterpriseGcpProjectId").is_none());
        extras.rollback().unwrap();
        assert_eq!(
            fs::read(home.join(".gemini/oauth_creds.json")).unwrap(),
            b"old credential"
        );
        assert!(!home.join(".gemini/google_accounts.json").exists());
    }
    #[test]
    fn legacy_profiles_do_not_get_new_side_effects() {
        let p = TestPlatform::new();
        let (mut profile, bundle) = data();
        profile.connection.clear();
        let mut extras = ExtraFiles::prepare(&profile, &bundle, &p.root, &p.root).unwrap();
        assert!(extras.edits.is_empty());
        extras.apply().unwrap();
        extras.commit();
    }
    #[test]
    fn enterprise_project_is_saved_without_changing_other_settings() {
        let p = TestPlatform::new();
        p.write("ag/User/settings.json", br#"{"keep":true}"#);
        let (mut profile, bundle) = data();
        profile
            .connection
            .insert("native_project_policy".into(), "gcp".into());
        profile
            .connection
            .insert("enterpriseGcpProjectId".into(), "native-project".into());
        let mut e =
            ExtraFiles::prepare(&profile, &bundle, &p.root.join("ag"), &p.root.join("home"))
                .unwrap();
        e.apply().unwrap();
        e.commit();
        assert!(fs::read_to_string(p.root.join("ag/User/settings.json"))
            .unwrap()
            .contains("native-project"));
    }
    #[test]
    fn signed_out_database_snapshot_restores_absence_not_an_invented_account() {
        let p = TestPlatform::new();
        let path = p.root.join("User/globalStorage/state.vscdb");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch("create table ItemTable(key text primary key,value);insert into ItemTable values('unrelated',x'0001');").unwrap();
        let before = DbSnapshot::capture(&p.root).unwrap();
        c.execute(
            "insert into ItemTable values(?1,?2)",
            rusqlite::params![KEYS[0], "new-auth"],
        )
        .unwrap();
        before.restore().unwrap();
        assert_eq!(
            c.query_row("select count(*) from ItemTable", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            c.query_row(
                "select value from ItemTable where key='unrelated'",
                [],
                |r| r.get::<_, Vec<u8>>(0)
            )
            .unwrap(),
            vec![0, 1]
        );
    }
    #[test]
    fn bad_settings_abort_before_any_credential_file_update() {
        let p = TestPlatform::new();
        p.write("ag/User/settings.json", b"not-json");
        let (profile, bundle) = data();
        assert!(
            ExtraFiles::prepare(&profile, &bundle, &p.root.join("ag"), &p.root.join("home"))
                .is_err()
        );
        assert!(!p.root.join("home/.gemini").exists());
    }
    #[test]
    fn externally_changed_credentials_are_not_overwritten_during_rollback() {
        let p = TestPlatform::new();
        let (profile, bundle) = data();
        let home = p.root.join("home");
        let mut e = ExtraFiles::prepare(&profile, &bundle, &p.root.join("ag"), &home).unwrap();
        e.apply().unwrap();
        fs::write(home.join(".gemini/oauth_creds.json"), b"external").unwrap();
        assert!(e.rollback().is_err());
        assert_eq!(
            fs::read(home.join(".gemini/oauth_creds.json")).unwrap(),
            b"external"
        );
    }
}
