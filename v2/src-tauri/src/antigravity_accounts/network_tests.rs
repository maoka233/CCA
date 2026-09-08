//! Synthetic HTTP/callback integration. Never contacts Google or starts an installed client.
use super::*;
use crate::{native_test_support::TestPlatform,core::ProfileRepository};
use serde_json::json;
use std::{fs,io::{Read,Write},net::{TcpListener,TcpStream},thread};
use base64::{engine::general_purpose::STANDARD,Engine as _};
fn user()->Value{json!({"id":"synthetic-user","email":"fixture@example.invalid","name":"Fixture"})}
fn clients()->discovery::Clients{discovery::Clients{ids:vec!["synthetic-client.example.invalid".into()],secrets:vec![]}}
fn runtime()->tokio::runtime::Runtime{tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()}
fn client()->reqwest::Client{reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(2)).build().unwrap()}
struct Reply{status:u16,body:String,delay:Duration}
impl Reply{fn json(status:u16,value:Value)->Self{Self{status,body:value.to_string(),delay:Duration::ZERO}}}
struct Server{base:String,seen:Arc<Mutex<Vec<String>>>,stop:Arc<AtomicBool>,handle:Option<JoinHandle<()>>}
impl Server{
 fn new(replies:Vec<Reply>)->Self{
  let listener=TcpListener::bind(("127.0.0.1",0)).unwrap();listener.set_nonblocking(true).unwrap();
  let base=format!("http://{}",listener.local_addr().unwrap());let stop=Arc::new(AtomicBool::new(false));let done=stop.clone();let seen=Arc::new(Mutex::new(vec![]));let requests=seen.clone();
  let handle=thread::spawn(move||{for reply in replies{
   let mut stream=loop{if done.load(Ordering::SeqCst){return;}match listener.accept(){Ok((s,_))=>break s,Err(e)if e.kind()==std::io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(5)),Err(_)=>return}};
   stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();stream.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
   let mut bytes=vec![];let mut needed=None;let mut buf=[0;4096];
   loop{if done.load(Ordering::SeqCst){return;}match stream.read(&mut buf){Ok(0)=>return,Ok(n)=>bytes.extend_from_slice(&buf[..n]),Err(e)if matches!(e.kind(),std::io::ErrorKind::TimedOut|std::io::ErrorKind::WouldBlock)=>continue,Err(_)=>return}
    if needed.is_none(){if let Some(end)=bytes.windows(4).position(|b|b==b"\r\n\r\n"){let head=String::from_utf8_lossy(&bytes[..end]);let n=head.lines().filter_map(|l|l.split_once(':')).find(|(k,_)|k.eq_ignore_ascii_case("content-length")).and_then(|(_,v)|v.trim().parse::<usize>().ok()).unwrap_or(0);needed=Some(end+4+n);}}
    if needed.is_some_and(|n|bytes.len()>=n){break;}assert!(bytes.len()<1024*1024);
   }
   requests.lock().unwrap().push(String::from_utf8(bytes).unwrap());
   let until=Instant::now()+reply.delay;while Instant::now()<until{if done.load(Ordering::SeqCst){return;}thread::sleep(Duration::from_millis(5));}
   let head=format!("HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",reply.status,reply.body.len());let _=stream.write_all(head.as_bytes());let _=stream.write_all(reply.body.as_bytes());
  }});Self{base,seen,stop,handle:Some(handle)}
 }
 fn endpoints(&self)->api::Endpoints{api::Endpoints{token:format!("{}/token",self.base),user:format!("{}/user",self.base),assist:vec![format!("{}/assist-primary",self.base),format!("{}/assist-secondary",self.base)]}}
}
impl Drop for Server{fn drop(&mut self){self.stop.store(true,Ordering::SeqCst);if let Some(h)=self.handle.take(){h.join().unwrap();}}}
fn good_replies()->Vec<Reply>{vec![Reply::json(200,json!({"access_token":"access-initial","refresh_token":"synthetic-refresh","expires_in":3600})),Reply::json(200,json!({"access_token":"access-refreshed","expires_in":3600})),Reply::json(200,user()),Reply::json(200,json!({"currentTier":{"id":"free","usesGcpTos":false}}))]}
fn options(p:&TestPlatform,server:&Server)->Options{Options{server:p.root.join("never-start-an-installed-server"),app_root:p.root.join("app"),clients:clients(),endpoints:server.endpoints(),timeout:Duration::from_secs(5),open_browser:false,validation:Some(Ok(()))}}
fn terminal(session:&Session)->LoginStatus{let end=Instant::now()+Duration::from_secs(7);loop{let s=session.status.lock().unwrap().clone();if !s.pending(){return s;}assert!(Instant::now()<end,"authorization did not terminate");thread::sleep(Duration::from_millis(10));}}
fn callback(status:&LoginStatus,valid:bool)->String{
 let url=reqwest::Url::parse(status.authorize_url.as_ref().unwrap()).unwrap();let query:BTreeMap<_,_>=url.query_pairs().into_owned().collect();let redirect=reqwest::Url::parse(&query["redirect_uri"]).unwrap();let port=redirect.port().unwrap();let state=if valid{query["state"].as_str()}else{"wrong-state"};
 let mut stream=TcpStream::connect(("127.0.0.1",port)).unwrap();stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();write!(stream,"GET /oauth-callback?state={state}&code=synthetic-code HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n").unwrap();let mut text=String::new();stream.read_to_string(&mut text).unwrap();text
}
fn direct(p:&TestPlatform){p.write("cca/network.json",br#"{"mode":"direct","proxy_url":""}"#);}

#[test]
fn serialized_state_matches_twelve_actual_v1_reference_cases(){
 let fixtures:Value=serde_json::from_str(include_str!("../../testdata/antigravity-login-v1-parity.json")).unwrap();let cases=fixtures["cases"].as_array().unwrap();assert_eq!(cases.len(),12);
 for row in cases{let cascade=row["cascade"].as_str().map(|s|STANDARD.decode(s).unwrap());assert_eq!(state::oauth_topic(&row["token"]).unwrap(),row["oauth_topic"]);assert_eq!(state::user_topic(&row["user"],&row["assist"],cascade.as_deref(),1000,50).unwrap(),row["user_topic"]);assert_eq!(state::credits_topic(1000,50),row["credits_topic"]);if let Some(c)=cascade{assert_eq!(state::cascade(row["user_topic"].as_str().unwrap()),Some(c));}}
}
#[test]
fn refresh_uses_the_client_that_exchanged_the_authorization_code(){
 let server=Server::new(good_replies());let t=runtime().block_on(api::exchange_and_refresh(&client(),&server.endpoints(),&clients(),"http://localhost:1234/oauth-callback","verifier","synthetic-code")).unwrap();assert_eq!(t["access_token"],"access-refreshed");assert_eq!(t["refresh_token"],"synthetic-refresh");let seen=server.seen.lock().unwrap();assert!(seen[0].contains("grant_type=authorization_code"));assert!(seen[1].contains("grant_type=refresh_token"));assert!(seen[1].contains("client_id=synthetic-client.example.invalid"));
}
#[test]
fn missing_refresh_token_is_not_accepted_as_a_complete_account(){let server=Server::new(vec![Reply::json(200,json!({"access_token":"short-lived"}))]);let e=runtime().block_on(api::exchange_and_refresh(&client(),&server.endpoints(),&clients(),"http://localhost:1234/oauth-callback","v","c")).unwrap_err();assert!(e.contains("长期授权"));assert_eq!(server.seen.lock().unwrap().len(),1);}
#[test]
fn invalid_grant_is_not_replayed_or_leaked_in_error(){let server=Server::new(vec![Reply::json(400,json!({"error":"invalid_grant","error_description":"must-not-echo-code"}))]);let mut c=clients();c.secrets=vec!["synthetic-one".into(),"synthetic-two".into()];let e=runtime().block_on(api::exchange_and_refresh(&client(),&server.endpoints(),&c,"http://localhost:1/oauth-callback","v","must-not-echo-code")).unwrap_err();assert!(!e.contains("must-not-echo-code"));assert_eq!(server.seen.lock().unwrap().len(),1);}
#[test]
fn only_explicit_client_mismatch_can_try_next_installed_secret(){let server=Server::new(vec![Reply::json(401,json!({"error":"invalid_client"})),Reply::json(200,json!({"access_token":"a","refresh_token":"r"})),Reply::json(200,json!({"access_token":"b"}))]);let mut c=clients();c.secrets=vec!["synthetic-one".into(),"synthetic-two".into()];runtime().block_on(api::exchange_and_refresh(&client(),&server.endpoints(),&c,"http://localhost:1/oauth-callback","v","c")).unwrap();let seen=server.seen.lock().unwrap();assert_eq!(seen.len(),3);assert!(seen[2].contains("client_secret=synthetic-two"));}
#[test]
fn assist_fallback_keeps_google_identity_and_endpoint_order(){let server=Server::new(vec![Reply::json(200,user()),Reply::json(503,json!({"error":"temporarily_unavailable"})),Reply::json(200,json!({"currentTier":{"id":"free"}}))]);let(u,s)=runtime().block_on(api::account_state(&client(),&server.endpoints(),&json!({"access_token":"synthetic"}))).unwrap();assert_eq!(u["email"],user()["email"]);assert_eq!(s["currentTier"]["id"],"free");let seen=server.seen.lock().unwrap();assert!(seen[1].starts_with("POST /assist-primary"));assert!(seen[2].starts_with("POST /assist-secondary"));}
#[test]
fn headless_requires_valid_auth_and_matching_email(){let server=Server::new(vec![Reply::json(200,json!({"hasToken":true})),Reply::json(200,json!({"authResult":{"hasValidAuth":true}})),Reply::json(200,json!({"userStatus":{"email":"fixture@example.invalid"}}))]);assert!(runtime().block_on(headless::verify_endpoint(&client(),&server.base,"csrf","fixture@example.invalid")).unwrap());assert!(server.seen.lock().unwrap().iter().all(|r|r.to_lowercase().contains("x-codeium-csrf-token: csrf")));}
#[test]
fn headless_rejects_other_identity_and_nonlocal_endpoint(){let server=Server::new(vec![Reply::json(200,json!({"hasToken":true})),Reply::json(200,json!({"authResult":{"hasValidAuth":true}})),Reply::json(200,json!({"userStatus":{"email":"another@example.invalid"}}))]);assert!(runtime().block_on(headless::verify_endpoint(&client(),&server.base,"csrf","fixture@example.invalid")).unwrap_err().contains("另一个账号"));assert!(runtime().block_on(headless::verify_endpoint(&client(),"https://example.invalid:9999","csrf","x")).is_err());}
#[test]
fn complete_synthetic_login_releases_port_and_persists_only_after_validation(){let p=Arc::new(TestPlatform::new());direct(&p);let server=Server::new(good_replies());let(s,initial)=launch(p.clone(),LoginInput::default(),options(&p,&server)).unwrap();assert!(callback(&initial,true).contains("200 OK"));let done=terminal(&s);assert_eq!(done.state,"completed","{}",done.message);assert_eq!(ProfileRepository::new(p.config_root()).list("antigravity").unwrap().len(),1);assert!(!serde_json::to_string(&done).unwrap().contains("access-refreshed"));let q:BTreeMap<_,_>=reqwest::Url::parse(initial.authorize_url.as_ref().unwrap()).unwrap().query_pairs().into_owned().collect();let port=reqwest::Url::parse(&q["redirect_uri"]).unwrap().port().unwrap();assert!(protocol::bind(&[port]).is_ok());assert_eq!(fs::read_dir(p.config_root().join("oauth-sessions")).unwrap().count(),0);}
#[test]
fn rejected_backend_validation_leaves_neither_profile_nor_vault_entry(){let p=Arc::new(TestPlatform::new());direct(&p);let server=Server::new(good_replies());let mut opts=options(&p,&server);opts.validation=Some(Err("synthetic validation failure".into()));let(s,initial)=launch(p.clone(),LoginInput::default(),opts).unwrap();callback(&initial,true);assert_eq!(terminal(&s).state,"error");assert!(p.vault.lock().unwrap().is_empty());assert!(ProfileRepository::new(p.config_root()).list("antigravity").unwrap().is_empty());}
#[test]
fn browser_wait_cancel_does_not_request_tokens_or_save(){let p=Arc::new(TestPlatform::new());direct(&p);let server=Server::new(vec![]);let(s,_)=launch(p.clone(),LoginInput::default(),options(&p,&server)).unwrap();assert_eq!(cancel_session(&s).unwrap().state,"cancelling");assert_eq!(terminal(&s).state,"cancelled");assert!(p.vault.lock().unwrap().is_empty());}
#[test]
fn wrong_state_keeps_real_authorization_waiting(){let p=Arc::new(TestPlatform::new());direct(&p);let server=Server::new(vec![]);let(s,initial)=launch(p.clone(),LoginInput::default(),options(&p,&server)).unwrap();assert!(callback(&initial,false).contains("400 Bad Request"));assert_eq!(s.status.lock().unwrap().state,"waiting");cancel_session(&s).unwrap();assert_eq!(terminal(&s).state,"cancelled");}
#[test]
fn cancel_during_exchange_prevents_late_vault_write(){let p=Arc::new(TestPlatform::new());direct(&p);let mut replies=good_replies();replies[0].delay=Duration::from_secs(2);let server=Server::new(replies);let(s,initial)=launch(p.clone(),LoginInput::default(),options(&p,&server)).unwrap();callback(&initial,true);let end=Instant::now()+Duration::from_secs(2);while server.seen.lock().unwrap().is_empty(){assert!(Instant::now()<end);thread::sleep(Duration::from_millis(10));}cancel_session(&s).unwrap();assert_eq!(terminal(&s).state,"cancelled");assert!(p.vault.lock().unwrap().is_empty());}
#[test]
fn callback_timeout_has_no_account_side_effects(){let p=Arc::new(TestPlatform::new());direct(&p);let server=Server::new(vec![]);let mut opts=options(&p,&server);opts.timeout=Duration::from_millis(60);let(s,_)=launch(p.clone(),LoginInput::default(),opts).unwrap();assert_eq!(terminal(&s).state,"error");assert!(p.vault.lock().unwrap().is_empty());}
