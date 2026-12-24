//! Disposable local-only sender for validating the real native Prime Drop UI.
//! Not an application entry point; never performs LAN discovery.
use rf_nearby::{Config,Nearby,NearbyListener,NetStatus,Offer,Peer,SpeedResult,TransferResult,Visibility};
use std::{path::PathBuf,sync::{Arc,mpsc},time::Duration};
struct Listener(mpsc::Sender<(u64,TransferResult)>);
impl NearbyListener for Listener {
    fn peers_changed(&self,_:Vec<Peer>){}
    fn offer(&self,_:Offer){}
    fn receiving(&self,_:Offer){}
    fn progress(&self,t:u64,done:u64,total:u64){println!("ACTUAL_PROGRESS {t} {done} {total}");}
    fn finished(&self,t:u64,r:TransferResult){let _=self.0.send((t,r));}
    fn pairing_code(&self,_:String,_:String){}
    fn paired(&self,_:String,_:bool){}
    fn speed_measured(&self,_:String,_:SpeedResult){}
    fn visibility_changed(&self,_:Visibility){}
    fn status(&self,s:NetStatus){println!("ACTUAL_STATUS {s:?}");}
}
fn main()->anyhow::Result<()> {
    let mut args=std::env::args().skip(1);
    let port:u16=args.next().ok_or_else(||anyhow::anyhow!("loopback port required"))?.parse()?;
    let path=PathBuf::from(args.next().ok_or_else(||anyhow::anyhow!("fixture path required"))?);
    anyhow::ensure!(path.is_file(),"fixture file must exist");
    let state=tempfile::tempdir()?;
    let (tx,rx)=mpsc::channel();
    let n=Nearby::start_with_visibility(Config{name:"Prime Drop loopback proof".into(),os:"linux".into(),state_dir:state.path().join("state").to_string_lossy().into(),inbox:state.path().join("inbox").to_string_lossy().into(),auto_accept_trusted:false,port:0,discovery:false,everyone_minutes:0,local_only:true},Arc::new(Listener(tx)),Visibility::Off)?;
    let t=n.send_to_address(format!("127.0.0.1:{port}"),vec![path.to_str().ok_or_else(||anyhow::anyhow!("fixture path is not UTF-8"))?.into()])?;
    println!("ACTUAL_SEND_ID {t}");
    let (id,result)=rx.recv_timeout(Duration::from_secs(210))?;
    anyhow::ensure!(id==t,"transfer receipt id mismatch");
    println!("ACTUAL_FINISHED id={id} success={} cancelled={} error={:?}",result.ok,result.cancelled,result.error);
    n.stop();Ok(())
}

