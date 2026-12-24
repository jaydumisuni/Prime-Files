//! A single lazy native Prime Drop worker. Reuses the qualified Ferry engine;
//! no UI-thread I/O, no listening before an explicit user toggle, no second
//! transfer engine. Native events, not estimates, drive the presentation.
use prime_files_core::prime_drop::{DropCommand,DropEvent,DropOffer,DropPeer,Visibility};
use crate::quickshare_provider as qs;
use rf_nearby::{Config,Nearby,NearbyListener,NetStatus,Offer,Peer,SpeedResult,TransferResult};
use std::{collections::{HashMap,HashSet},io,path::PathBuf,sync::{Arc,atomic::{AtomicBool,Ordering},mpsc},time::{Duration,Instant}};

pub struct NativeDropConfig {
    pub name:String,pub os:String,pub state_dir:PathBuf,pub inbox:PathBuf,
    pub discovery:bool,pub local_only:bool,
}
pub struct NativeDropLink {pub commands:NativeCommandSink,pub events:async_channel::Receiver<DropEvent>}
#[derive(Clone)]
pub struct NativeCommandSink(Arc<Sink>);
struct Sink {tx:mpsc::Sender<WorkerMessage>,alive:Arc<AtomicBool>}
impl Drop for Sink {fn drop(&mut self){let _=self.tx.send(WorkerMessage::Shutdown);}}
impl NativeCommandSink {
    pub fn try_send(&self,cmd:DropCommand)->bool {self.0.tx.send(WorkerMessage::Command(cmd)).is_ok()}
    pub fn is_closed(&self)->bool{!self.0.alive.load(Ordering::Acquire)}
    #[cfg(test)]
    fn send_to_test_peer(&self,id:String,port:u16,name:String,paths:Vec<PathBuf>)->bool { self.0.tx.send(WorkerMessage::SendTestPeer{id,port,name,paths}).is_ok() }
    #[cfg(test)]
    fn probe(&self)->Option<(String,u16)> {
        let (tx,rx)=mpsc::channel();
        self.0.tx.send(WorkerMessage::Probe(tx)).ok()?;
        rx.recv_timeout(Duration::from_secs(5)).ok().flatten()
    }
}
enum WorkerMessage {
    Command(DropCommand), Receipt(u64,NativeReceipt), MobileReceipt(u64,Option<String>), Shutdown,
    #[cfg(test)] Probe(mpsc::Sender<Option<(String,u16)>>),
    #[cfg(test)] SendTestPeer{id:String,port:u16,name:String,paths:Vec<PathBuf>},
}
enum NativeReceipt {Event(DropEvent),Dismissed(u64,u64)}
struct Listener {generation:u64,tx:mpsc::Sender<WorkerMessage>}
impl Listener {fn report(&self,event:DropEvent){let _=self.tx.send(WorkerMessage::Receipt(self.generation,NativeReceipt::Event(event)));}}
fn offer(o:Offer)->DropOffer{
    DropOffer{id:o.id,transfer:o.transfer,from_id:o.from_id,from_name:o.from_name,names:o.names,total_bytes:o.total_bytes,verification:None}
}
impl NearbyListener for Listener {
    fn peers_changed(&self,peers:Vec<Peer>){
        self.report(DropEvent::Peers(peers.into_iter().map(|p|DropPeer{id:p.id,name:p.name,transport:"Prime Drop".into()}).collect()));
    }
    fn offer(&self,o:Offer){self.report(DropEvent::Offer(offer(o)));}
    fn offer_dismissed(&self,id:u64,transfer:u64){let _=self.tx.send(WorkerMessage::Receipt(self.generation,NativeReceipt::Dismissed(id,transfer)));}
    fn receiving(&self,o:Offer){self.report(DropEvent::Receiving(offer(o)));}
    fn progress(&self,transfer:u64,done:u64,total:u64){self.report(DropEvent::Progress{transfer,done,total});}
    fn finished(&self,transfer:u64,r:TransferResult){self.report(DropEvent::Finished{transfer,success:r.ok});}
    // Existing explicit offer consent works without pairing. Never silently
    // confirm an unsolicited pairing request; the protocol times it out.
    fn pairing_code(&self,_:String,_:String){}
    fn paired(&self,_:String,_:bool){}
    fn speed_measured(&self,_:String,_:SpeedResult){}
    fn visibility_changed(&self,v:rf_nearby::Visibility){if v==rf_nearby::Visibility::Off{self.report(DropEvent::VisibilityEnded);}}
    fn status(&self,s:NetStatus){match s{NetStatus::Ready=>self.report(DropEvent::ProviderReady),
        NetStatus::DiscoveryUnavailable{reason}=>self.report(DropEvent::ProviderProblem(reason))}}
}
struct Worker {
    cfg:NativeDropConfig,tx:mpsc::Sender<WorkerMessage>,events:async_channel::Sender<DropEvent>,
    nearby:Option<Arc<Nearby>>,generation:u64,deadline:Option<Instant>,
    enabled:bool,active:HashSet<u64>,offers:HashMap<u64,u64>,
    native_peers:Vec<DropPeer>,mobile:Option<qs::ChildLink>,mobile_view:qs::Projection,mobile_gen:u64,
}
impl Worker {
    fn emit(&self,event:DropEvent){let _=self.events.send_blocking(event);}
    fn ensure_started(&mut self)->bool{
        if self.nearby.is_some(){return true;}
        self.generation=self.generation.wrapping_add(1);
        let cfg=Config{name:self.cfg.name.clone(),os:self.cfg.os.clone(),
            state_dir:self.cfg.state_dir.to_string_lossy().into_owned(),
            inbox:self.cfg.inbox.to_string_lossy().into_owned(),
            auto_accept_trusted:false,port:0,discovery:self.cfg.discovery,everyone_minutes:0,local_only:self.cfg.local_only};
        match Nearby::start_with_visibility(cfg,Arc::new(Listener{generation:self.generation,tx:self.tx.clone()}),rf_nearby::Visibility::Off){
            Ok(n)=>{self.nearby=Some(n);self.emit(DropEvent::ProviderSessionStarted);true}
            Err(e)=>{self.emit(DropEvent::ProviderProblem(e.to_string()));false}
        }
    }
    fn all_peers(&self){let mut peers=self.native_peers.clone();peers.extend(self.mobile_view.peers());self.emit(DropEvent::Peers(peers));}
    fn mobile_ensure(&mut self){
        if self.mobile.is_some() || self.cfg.local_only {return;}
        let Some(exe)=qs::installed_binary()else{
            self.emit(DropEvent::MobileStatus(quickshare_availability()));
            return;
        };
        self.mobile_gen=self.mobile_gen.wrapping_add(1);
        let generation=self.mobile_gen;let tx=self.tx.clone();
        match qs::ChildLink::launch(&exe,&self.cfg.inbox,move|line|{let _=tx.send(WorkerMessage::MobileReceipt(generation,line));}){
            Ok(child)=>{self.mobile=Some(child);self.emit(DropEvent::MobileStatus("Connecting Quick Share provider".into()));},
            Err(e)=>self.emit(DropEvent::MobileStatus(format!("Quick Share provider unavailable: {e}"))),
        }
    }
    fn mobile_stop(&mut self,reason:&str){
        if self.mobile.take().is_some(){
            self.mobile_gen=self.mobile_gen.wrapping_add(1);
            for ev in self.mobile_view.reset(){self.emit(ev);}
            self.all_peers();self.emit(DropEvent::MobileStatus(reason.into()));
        }
    }
    fn mobile_send(&mut self,value:serde_json::Value){
        if let Some(child)=&mut self.mobile{if child.send(value).is_err(){self.mobile_stop("Quick Share provider disconnected");}}
    }
    fn mobile_receipt(&mut self,line:Option<String>){
        let Some(line)=line else {self.mobile_stop("Quick Share provider disconnected");return;};
        let previous=self.mobile_view.peers();
        match self.mobile_view.receive(&line){
            Ok(events)=>{for event in events{self.emit(event);}if previous!=self.mobile_view.peers(){self.all_peers();}self.maybe_unload();},
            Err(e)=>self.mobile_stop(&format!("Quick Share protocol error: {e}")),
        }
    }
    fn off(&mut self){
        self.enabled=false;self.deadline=None;
        if let Some(n)=&self.nearby{n.set_visibility(rf_nearby::Visibility::Off);}
        self.mobile_send(qs::visibility(None));
        self.emit(DropEvent::VisibilityEnded);self.maybe_unload();
    }
    fn maybe_unload(&mut self){
        if !self.enabled && self.active.is_empty(){
            if let Some(n)=self.nearby.take(){
                self.generation=self.generation.wrapping_add(1);
                n.stop();self.native_peers.clear();self.all_peers();
            }
        }
        if !self.enabled && !self.mobile_view.busy(){self.mobile_stop("Quick Share provider off");}
    }
    fn handle_command(&mut self,cmd:DropCommand){
        match cmd{
            DropCommand::Visibility(Some(v))=>{
                let native_started=self.ensure_started();
                self.mobile_ensure();
                if native_started || self.mobile.is_some(){
                    self.enabled=true;
                    self.deadline=v.millis().map(|ms|Instant::now()+Duration::from_millis(ms));
                    if let Some(n)=&self.nearby{n.set_visibility(rf_nearby::Visibility::Everyone);}
                    self.mobile_send(qs::visibility(Some(v)));
                }else{self.off();}
            }
            DropCommand::Visibility(None)=>self.off(),
            DropCommand::Refresh=>{if let Some(n)=&self.nearby{n.refresh();}}
            DropCommand::Send{peer_id,paths}=>{
                if qs::owns_peer(&peer_id) {
                    if !self.enabled || self.mobile.is_none(){self.emit(DropEvent::MobileStatus("Quick Share provider not connected".into()));return;}
                    match self.mobile_view.send(&peer_id,&paths){Ok(v)=>self.mobile_send(v),Err(e)=>self.emit(DropEvent::MobileStatus(e))} return;
                }
                let Some(n)=&self.nearby else{self.emit(DropEvent::ProviderProblem("Prime Drop is off".into()));return;};
                let Some(peer)=n.peers().into_iter().find(|p|p.id==peer_id) else{self.emit(DropEvent::ProviderProblem("Device is no longer nearby".into()));return;};
                self.send_paths(peer_id,peer.name,paths,None);
            }
            DropCommand::Accept(id)=>{
                if qs::owns_transfer(id){if let Some(value)=self.mobile_view.consent(id,true){self.mobile_send(value);}return;}
                if self.offers.contains_key(&id){if let Some(n)=&self.nearby{n.accept(id,self.cfg.inbox.to_string_lossy().into_owned());}}
            }
            DropCommand::Decline(id)=>{
                if qs::owns_transfer(id){if let Some(value)=self.mobile_view.consent(id,false){self.mobile_send(value);}return;}
                if self.offers.contains_key(&id){if let Some(n)=&self.nearby{n.reject(id);}}
            }
        }
    }
    fn send_paths(&mut self,peer_id:String,peer_name:String,paths:Vec<PathBuf>,test_port:Option<u16>){
        let Some(n)=&self.nearby else{return;};
        let paths_text:Option<Vec<String>>=paths.iter().map(|p|p.to_str().map(str::to_owned)).collect();
        let Some(paths_text)=paths_text else{self.emit(DropEvent::ProviderProblem("A selected file path cannot be represented by the native provider".into()));return;};
        if paths_text.is_empty(){return;}
        let names=paths.iter().map(|p|p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()).collect();
        // Direct-address proof is used only by loopback tests. Production
        // sends resolve the selected actual discovery peer through Nearby.
        let result=match test_port {
            Some(port) if self.cfg.local_only=>n.send_to_address(format!("127.0.0.1:{port}"),paths_text),
            Some(_)=>return,
            None=>n.send(peer_id.clone(),paths_text),
        };
        match result{
            Ok(transfer)=>{self.active.insert(transfer);self.emit(DropEvent::Sending{transfer,peer_id,peer_name,names,total_bytes:0});}
            Err(e)=>self.emit(DropEvent::ProviderProblem(e.to_string())),
        }
    }
    fn handle_receipt(&mut self,receipt:NativeReceipt){
        match receipt{
            NativeReceipt::Dismissed(id,transfer)=>{
                self.offers.remove(&id);self.active.remove(&transfer);self.emit(DropEvent::OfferDismissed(id));self.maybe_unload();
            }
            NativeReceipt::Event(DropEvent::Peers(peers))=>{self.native_peers=peers;self.all_peers();}
            NativeReceipt::Event(event)=>{
                match &event{
                    DropEvent::Offer(o)=>{self.active.insert(o.transfer);self.offers.insert(o.id,o.transfer);}
                    DropEvent::Receiving(o)=>{self.offers.remove(&o.id);self.active.insert(o.transfer);}
                    DropEvent::Finished{transfer,..}=>{
                        self.active.remove(transfer);
                        let stale:Vec<_>=self.offers.iter().filter(|(_,t)|*t==transfer).map(|(id,_)|*id).collect();
                        for id in stale{self.offers.remove(&id);self.emit(DropEvent::OfferDismissed(id));}
                    }
                    _=>{}
                }
                self.emit(event);
                self.maybe_unload();
            }
        }
    }
    fn run(mut self,rx:mpsc::Receiver<WorkerMessage>){
        loop{
            // Both visibility and its expiry belong to the provider, even
            // while the main window is hidden. No polling when idle.
            let message=if let Some(t)=self.deadline{
                match rx.recv_timeout(t.saturating_duration_since(Instant::now())){
                    Ok(m)=>Some(m),Err(mpsc::RecvTimeoutError::Timeout)=>{self.off();continue;},Err(_)=>None,
                }
            }else{rx.recv().ok()};
            match message{
                Some(WorkerMessage::Command(c))=>self.handle_command(c),
                Some(WorkerMessage::Receipt(g,r))=>{if g==self.generation{self.handle_receipt(r);}}
                Some(WorkerMessage::MobileReceipt(g,line))=>{if g==self.mobile_gen{self.mobile_receipt(line);}}
                #[cfg(test)] Some(WorkerMessage::SendTestPeer{id,port,name,paths})=>self.send_paths(id,name,paths,Some(port)),
                #[cfg(test)] Some(WorkerMessage::Probe(tx))=>{let _=tx.send(self.nearby.as_ref().map(|n|(n.id(),n.port())));}
                Some(WorkerMessage::Shutdown)|None=>break,
            }
            if self.deadline.is_some_and(|d|Instant::now()>=d){self.off();}
        }
        self.mobile_stop("Quick Share provider off");
        if let Some(n)=self.nearby.take(){n.stop();}
    }
}
/// Starts the idle command worker. All native sockets and runtime threads are
/// created only after the user turns Prime Drop on.
pub fn quickshare_availability()->String {
    if !cfg!(windows){"Quick Share Windows provider unavailable on this platform".into()}
    else if qs::installed_binary().is_none(){"Quick Share provider not installed".into()}
    else {"Quick Share provider off".into()}
}
pub fn start(cfg:NativeDropConfig)->io::Result<NativeDropLink>{
    let (tx,rx)=mpsc::channel();
    let (events,event_rx)=async_channel::unbounded();
    let alive=Arc::new(AtomicBool::new(true));let mark=alive.clone();
    let worker=Worker{cfg,tx:tx.clone(),events,nearby:None,generation:0,deadline:None,enabled:false,active:HashSet::new(),offers:HashMap::new(),native_peers:Vec::new(),mobile:None,mobile_view:qs::Projection::default(),mobile_gen:0};
    std::thread::Builder::new().name("prime-drop-native".into()).spawn(move||{worker.run(rx);mark.store(false,Ordering::Release);})?;
    Ok(NativeDropLink{commands:NativeCommandSink(Arc::new(Sink{tx,alive})),events:event_rx})
}

#[cfg(test)]
mod tests {
    use super::*;
    use prime_files_core::prime_drop::{DropCommand,DropEvent,Visibility};
    use rf_nearby::{Config,Nearby,NearbyListener,NetStatus,Offer,Peer,SpeedResult,TransferResult};
    use std::{path::Path, sync::{Arc,mpsc},time::{Duration,Instant}};
    struct Other(mpsc::Sender<TransferResult>);
    impl NearbyListener for Other {
        fn peers_changed(&self,_:Vec<Peer>){}
        fn offer(&self,_:Offer){}
        fn receiving(&self,_:Offer){}
        fn progress(&self,_:u64,_:u64,_:u64){}
        fn finished(&self,_:u64,result:TransferResult){let _=self.0.send(result);}
        fn pairing_code(&self,_:String,_:String){}
        fn paired(&self,_:String,_:bool){}
        fn speed_measured(&self,_:String,_:SpeedResult){}
        fn visibility_changed(&self,_:rf_nearby::Visibility){}
        fn status(&self,_:NetStatus){}
    }
    fn other(root:&Path)->(Arc<Nearby>,mpsc::Receiver<TransferResult>){
        let (tx,rx)=mpsc::channel();
        let n=Nearby::start(Config{name:"Loopback sender".into(),os:"linux".into(),
            state_dir:root.join("other_state").to_string_lossy().into_owned(),
            inbox:root.join("other_inbox").to_string_lossy().into_owned(),auto_accept_trusted:false,
            port:0,discovery:false,everyone_minutes:0,local_only:true},Arc::new(Other(tx))).unwrap();
        (n,rx)
    }
    fn wait_for(rx:&async_channel::Receiver<DropEvent>, mut pred:impl FnMut(&DropEvent)->bool)->DropEvent{
        let deadline=Instant::now()+Duration::from_secs(20);
        loop{
            if let Ok(e)=rx.try_recv(){if pred(&e){return e;}}
            assert!(Instant::now()<deadline,"no matching native receipt");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn real_loopback_offer_accept_decline_and_visibility_idle() {
        let dir=tempfile::tempdir().unwrap();
        let inbox=dir.path().join("inbox");
        let link=start(NativeDropConfig{name:"Prime Drop fixture".into(),os:"linux".into(),
            state_dir:dir.path().join("state"),inbox:inbox.clone(),discovery:false,local_only:true}).unwrap();
        assert!(link.commands.probe().is_none(),"native transport must be idle until enabled");
        assert!(link.commands.try_send(DropCommand::Visibility(Some(Visibility::Seconds30))));
        wait_for(&link.events,|x|matches!(x,DropEvent::ProviderReady));
        let (_,port)=link.commands.probe().unwrap();
        let (other,finished)=other(dir.path());
        let file=dir.path().join("receipt.txt");std::fs::write(&file,b"Prime Drop receipt test").unwrap();
        other.send_to_address(format!("127.0.0.1:{port}"),vec![file.to_string_lossy().into_owned()]).unwrap();
        let DropEvent::Offer(offer)=wait_for(&link.events,|x|matches!(x,DropEvent::Offer(_))) else{unreachable!()};
        assert_eq!(offer.names,vec!["receipt.txt"]);
        assert!(!inbox.join("receipt.txt").exists());
        assert!(link.commands.try_send(DropCommand::Accept(offer.id)));
        let DropEvent::Receiving(receipt)=wait_for(&link.events,|x|matches!(x,DropEvent::Receiving(_))) else{unreachable!()};
        assert_eq!(offer,receipt);
        let end=wait_for(&link.events,|x|matches!(x,DropEvent::Finished{transfer,success:true} if *transfer==offer.transfer));
        assert!(matches!(end,DropEvent::Finished{success:true,..}));
        assert!(finished.recv_timeout(Duration::from_secs(20)).unwrap().ok);
        assert_eq!(std::fs::read(inbox.join("receipt.txt")).unwrap(),std::fs::read(&file).unwrap());
        let refused=dir.path().join("decline.txt");std::fs::write(&refused,b"refused").unwrap();
        other.send_to_address(format!("127.0.0.1:{port}"),vec![refused.to_string_lossy().into_owned()]).unwrap();
        let DropEvent::Offer(offer)=wait_for(&link.events,|x|matches!(x,DropEvent::Offer(_))) else{unreachable!()};
        assert!(link.commands.try_send(DropCommand::Decline(offer.id)));
        wait_for(&link.events,|x|matches!(x,DropEvent::OfferDismissed(id) if *id==offer.id));
        assert!(!finished.recv_timeout(Duration::from_secs(20)).unwrap().ok);
        assert!(!inbox.join("decline.txt").exists());
        // Manually turn Off; no popup or app tick is necessary to free native provider.
        assert!(link.commands.try_send(DropCommand::Visibility(None)));
        wait_for(&link.events,|x|matches!(x,DropEvent::VisibilityEnded));
        let deadline=Instant::now()+Duration::from_secs(5);
        while link.commands.probe().is_some(){assert!(Instant::now()<deadline);std::thread::sleep(Duration::from_millis(20));}
    }

    #[test]
    fn real_bidirectional_worker_receipts_and_independent_visibility_expiry() {
        let root=tempfile::tempdir().unwrap();
        let make=|name:&str|start(NativeDropConfig{name:name.into(),os:"linux".into(),
            state_dir:root.path().join(format!("{name}-state")),inbox:root.path().join(format!("{name}-inbox")),
            discovery:false,local_only:true}).unwrap();
        let a=make("A");let b=make("B");
        assert!(a.commands.try_send(DropCommand::Visibility(Some(Visibility::Always))));
        assert!(b.commands.try_send(DropCommand::Visibility(Some(Visibility::Seconds30))));
        wait_for(&a.events,|x|matches!(x,DropEvent::ProviderReady));
        wait_for(&b.events,|x|matches!(x,DropEvent::ProviderReady));
        let (peer,port)=b.commands.probe().unwrap();
        let file=root.path().join("outbound.txt");std::fs::write(&file,b"real outbound fixture").unwrap();
        assert!(a.commands.send_to_test_peer(peer.clone(),port,"B".into(),vec![file.clone()]));
        let DropEvent::Sending{transfer,..}=wait_for(&a.events,|x|matches!(x,DropEvent::Sending{peer_id,..} if *peer_id==peer)) else{unreachable!()};
        let DropEvent::Offer(o)=wait_for(&b.events,|x|matches!(x,DropEvent::Offer(_))) else{unreachable!()};
        assert!(b.commands.try_send(DropCommand::Accept(o.id)));
        wait_for(&b.events,|x|matches!(x,DropEvent::Receiving(receipt) if *receipt==o));
        wait_for(&a.events,|x|matches!(x,DropEvent::Finished{transfer:id,success:true} if *id==transfer));
        wait_for(&b.events,|x|matches!(x,DropEvent::Finished{transfer:id,success:true} if *id==o.transfer));
        assert_eq!(std::fs::read(root.path().join("B-inbox/outbound.txt")).unwrap(),std::fs::read(file).unwrap());
        // No app/window ticks or manual Off. The actual native provider's own
        // deadline expires and its endpoint unloads.
        let deadline=Instant::now()+Duration::from_secs(36);
        loop {
            if let Ok(DropEvent::VisibilityEnded)=b.events.try_recv(){break;}
            assert!(Instant::now()<deadline,"native visibility did not expire");
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(b.commands.probe().is_none());
        assert!(a.commands.probe().is_some());
    }
}

