//! Session-local Prime Drop selection and popup lifecycle.
//! Transport receipts are separate; this does not simulate device discovery or transfers.
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    Seconds30,
    #[default]
    Minutes10,
    Always,
}
impl Visibility {
    pub fn millis(self) -> Option<u64> {
        match self { Self::Seconds30 => Some(30_000), Self::Minutes10 => Some(600_000), Self::Always => None }
    }
    pub fn label(self) -> &'static str {
        match self { Self::Seconds30 => "30 seconds", Self::Minutes10 => "10 minutes", Self::Always => "Always" }
    }
}
pub const POPUP_IDLE_MS: u64 = 90_000;

#[derive(Debug, Default)]
pub struct DropState {
    visible: bool,
    enabled: bool,
    duration: Visibility,
    last_activity: u64,
    expires_at: Option<u64>,
    paths: Vec<PathBuf>,
}
impl DropState {
    pub fn visible(&self) -> bool { self.visible }
    pub fn enabled(&self) -> bool { self.enabled }
    pub fn duration(&self) -> Visibility { self.duration }
    pub fn paths(&self) -> &[PathBuf] { &self.paths }
    pub fn show(&mut self, now: u64) { self.visible = true; self.touch(now); }
    pub fn hide(&mut self) { self.visible = false; }
    /// Provider visibility expiration is independent of popup inactivity.
    pub fn end_visibility(&mut self) { self.enabled=false; self.expires_at=None; }
    pub fn touch(&mut self, now: u64) { self.last_activity = now; }
    pub fn set_enabled(&mut self, enabled: bool, now: u64) {
        self.enabled = enabled;
        self.expires_at = if enabled { self.duration.millis().map(|ms| now.saturating_add(ms)) } else { None };
        self.touch(now);
    }
    pub fn set_duration(&mut self, duration: Visibility, now: u64) {
        self.duration = duration;
        self.set_enabled(self.enabled, now);
    }
    pub fn add_paths(&mut self, paths: impl IntoIterator<Item=PathBuf>, now: u64) {
        for path in paths {
            if !self.paths.contains(&path) { self.paths.push(path); }
        }
        self.touch(now);
    }
    pub fn remove(&mut self, index: usize, now: u64) {
        if index < self.paths.len() { self.paths.remove(index); }
        self.touch(now);
    }
    pub fn tick(&mut self, now: u64, engaged: bool) {
        if self.expires_at.is_some_and(|end| now >= end) { self.enabled = false; self.expires_at = None; }
        if engaged { self.touch(now); }
        if self.visible && now.saturating_sub(self.last_activity) >= POPUP_IDLE_MS { self.hide(); }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    #[test]
    fn queue_survives_hide_and_reopen_and_removal_is_selection_only() {
        let mut state = DropState::default();
        state.show(0);
        state.add_paths([PathBuf::from("/tmp/a"),PathBuf::from("/tmp/b"),PathBuf::from("/tmp/a")],1);
        assert_eq!(state.paths().len(),2);
        state.hide();
        state.show(100);
        assert_eq!(state.paths().len(),2);
        state.remove(0,101);
        assert_eq!(state.paths(), &[PathBuf::from("/tmp/b")]);
    }
    #[test]
    fn idle_hide_is_independent_of_visibility_and_active_drag() {
        let mut state = DropState::default();
        state.show(0);
        state.set_enabled(true,0);
        state.set_duration(Visibility::Always,0);
        state.tick(100_000,true);
        assert!(state.visible());
        state.tick(190_001,false);
        assert!(!state.visible());
        assert!(state.enabled());
    }
    #[test]
    fn duration_expiry_does_not_clear_selection_or_close_panel() {
        let mut state = DropState::default();
        state.show(0);
        state.set_enabled(true,0);
        state.set_duration(Visibility::Seconds30,0);
        state.add_paths([PathBuf::from("/tmp/a")],1);
        state.tick(30_001,false);
        assert!(!state.enabled());
        assert!(state.visible());
        assert_eq!(state.paths().len(),1);
    }
}

/// Device and transport labels supplied by the real discovery provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropPeer { pub id: String, pub name: String, pub transport: String }

/// Incoming offer metadata supplied by the provider; not an accepted transfer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropOffer {
    pub id: u64, pub transfer: u64, pub from_id: String, pub from_name: String,
    pub names: Vec<String>, pub total_bytes: u64,
    pub verification: Option<String>,
}
/// Panel requests are translated by the existing Ferry/native provider; the
/// UI does not open sockets or write received files itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropCommand {
    Visibility(Option<Visibility>), Refresh,
    Send { peer_id: String, paths: Vec<PathBuf> },
    Accept(u64), Decline(u64),
}
/// Native transport events corresponding to Ferry's NearbyListener callbacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropEvent {
    Peers(Vec<DropPeer>), Offer(DropOffer), Receiving(DropOffer),
    OfferDismissed(u64),
    Sending { transfer: u64, peer_id: String, peer_name: String, names: Vec<String>, total_bytes: u64 },
    Progress { transfer: u64, done: u64, total: u64 },
    Finished { transfer: u64, success: bool },
    TransferPin { transfer:u64, pin:String }, MobileStatus(String),
    ProviderSessionStarted, ProviderReady, ProviderProblem(String), VisibilityEnded, Disconnected,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropTransfer {
    pub transfer: u64, pub peer_id: String, pub peer_name: String, pub names: Vec<String>,
    pub done: u64, pub total: u64, pub finished: Option<bool>, pub pin:Option<String>,
}
impl DropTransfer {
    /// Unknown totals get no fabricated percentage; 100 is a completion receipt.
    pub fn percent(&self) -> Option<u8> {
        if self.finished==Some(true) { return Some(100); }
        if self.total==0 { return None; }
        Some(((u128::from(self.done.min(self.total))*100/u128::from(self.total)).min(99)) as u8)
    }
}
/// Presentation is only a projection of receipts; native providers still own
/// peer discovery, accepted transfers, retries, and verified writes.
#[derive(Default, Debug)]
pub struct DropPresentation {
    pub peers: Vec<DropPeer>, pub offer: Option<DropOffer>, pub problem: Option<String>,
    pub mobile_status: Option<String>,
    queued_offers: std::collections::VecDeque<DropOffer>,
    pub sending: Option<DropTransfer>, pub receiving: Option<DropTransfer>,
}
impl DropPresentation {
    fn consume_offer(&mut self,id:u64) {
        if self.offer.as_ref().is_some_and(|o|o.id==id) { self.offer=self.queued_offers.pop_front(); }
        else { self.queued_offers.retain(|o|o.id!=id); }
    }
    pub fn apply(&mut self,event:DropEvent) {
        match event {
            DropEvent::Peers(peers)=> self.peers=peers,
            DropEvent::Offer(offer)=> {
                if self.offer.as_ref().is_some_and(|o|o.id==offer.id) || self.queued_offers.iter().any(|o|o.id==offer.id) {return;}
                if self.offer.is_none(){self.offer=Some(offer);}else{self.queued_offers.push_back(offer);}
            }
            DropEvent::OfferDismissed(id)=>self.consume_offer(id),
            DropEvent::Receiving(o)=> {
                self.consume_offer(o.id);
                self.receiving=Some(DropTransfer {transfer:o.transfer,peer_id:o.from_id,peer_name:o.from_name,names:o.names,done:0,total:o.total_bytes,finished:None,pin:o.verification});
            }
            DropEvent::Sending{transfer,peer_id,peer_name,names,total_bytes}=> {
                self.sending=Some(DropTransfer{transfer,peer_id,peer_name,names,done:0,total:total_bytes,finished:None,pin:None});
            }
            DropEvent::Progress{transfer,done,total}=> {
                for item in [&mut self.receiving,&mut self.sending].into_iter().flatten() {
                    if item.transfer==transfer && item.finished.is_none() {
                        item.total=total;
                        item.done=item.done.max(done.min(total));
                    }
                }
            }
            DropEvent::Finished{transfer,success}=> {
                for item in [&mut self.receiving,&mut self.sending].into_iter().flatten() {
                    if item.transfer==transfer && item.finished.is_none() {item.finished=Some(success);}
                }
            }
            DropEvent::TransferPin{transfer,pin}=>{
                for item in [&mut self.receiving,&mut self.sending].into_iter().flatten(){
                    if item.transfer==transfer && item.finished.is_none(){item.pin=Some(pin.clone());}
                }
            }
            DropEvent::MobileStatus(message)=>self.mobile_status=Some(message),
            DropEvent::ProviderSessionStarted=>*self=Self::default(),
            DropEvent::ProviderReady=>self.problem=None,
            DropEvent::ProviderProblem(reason)=>self.problem=Some(reason),
            DropEvent::VisibilityEnded=>{},
            DropEvent::Disconnected=> {
                self.peers.clear(); self.offer=None; self.queued_offers.clear();
                for item in [&mut self.receiving,&mut self.sending].into_iter().flatten() {
                    if item.finished.is_none(){item.finished=Some(false);}
                }
            }
        }
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    fn offer() -> DropOffer { DropOffer { id: 8, transfer: 12, from_id: "peer-a".into(), from_name: "Device".into(), names: vec!["test.txt".into()], total_bytes: 1000, verification:None } }
    #[test]
    fn offer_is_not_receiving_until_provider_confirms() {
        let mut view=DropPresentation::default();
        view.apply(DropEvent::Offer(offer()));
        assert_eq!(view.offer.as_ref().unwrap().id,8);
        assert!(view.receiving.is_none());
        view.apply(DropEvent::Progress { transfer:12, done:500, total:1000 });
        assert!(view.receiving.is_none());
        view.apply(DropEvent::Receiving(offer()));
        assert!(view.offer.is_none());
        assert_eq!(view.receiving.as_ref().unwrap().percent(),Some(0));
        view.apply(DropEvent::Progress{transfer:12,done:640,total:1000});
        assert_eq!(view.receiving.as_ref().unwrap().percent(),Some(64));
    }
    #[test]
    fn progress_is_transfer_correlated_and_never_fake_complete() {
        let mut view=DropPresentation::default();
        view.apply(DropEvent::Sending {transfer:21,peer_id:"peer-a".into(),peer_name:"Device".into(),names:vec!["test.txt".into()],total_bytes:100});
        view.apply(DropEvent::Progress{transfer:22,done:100,total:100});
        assert_eq!(view.sending.as_ref().unwrap().percent(),Some(0));
        view.apply(DropEvent::Progress{transfer:21,done:150,total:100});
        assert_eq!(view.sending.as_ref().unwrap().percent(),Some(99));
        view.apply(DropEvent::Finished{transfer:21,success:true});
        assert_eq!(view.sending.as_ref().unwrap().percent(),Some(100));
    }
}

