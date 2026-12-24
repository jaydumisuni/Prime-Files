//! Native machine navigation. Enumeration is called by the existing background
//! places reader; ejection always revalidates the observed attachment.
use std::path::Path;

pub(crate) fn display_name(name: &str, directory: bool, show_extensions: bool) -> &str {
    if directory || show_extensions { return name; }
    Path::new(name).file_stem().and_then(|v| v.to_str()).unwrap_or(name)
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Volume {
    pub name: String,
    pub mount: String,
    pub device: String,
    pub uuid: String,
    pub major_minor: String,
    pub space: Option<(u64,u64)>,
}

#[cfg(target_os = "linux")]
impl Volume {
    pub(crate) fn is_system(&self) -> bool { self.mount == "/" }
    pub(crate) fn can_unmount(&self) -> bool {
        user_mount(&self.mount) && !self.uuid.is_empty() && !self.major_minor.is_empty()
            && self.device.starts_with("/dev/")
    }
    pub(crate) fn same_attachment(&self, other: &Self) -> bool {
        self.uuid == other.uuid && self.major_minor == other.major_minor
            && self.device == other.device && self.mount == other.mount
    }
}

#[cfg(target_os = "linux")]
fn user_mount(mount: &str) -> bool {
    let path = Path::new(mount);
    ["/run/media", "/media", "/mnt"].iter().any(|root| path.starts_with(root) && path != Path::new(root))
}

#[cfg(target_os = "linux")]
pub(crate) fn parse_volumes(input: &str, host: &str) -> Result<Vec<Volume>, serde_json::Error> {
    let json: serde_json::Value = serde_json::from_str(input)?;
    fn scan(node: &serde_json::Value, host: &str, result: &mut Vec<Volume>) {
        let value = |k: &str| node[k].as_str().unwrap_or("").to_string();
        let mounts: Vec<_> = node["mountpoints"].as_array().into_iter().flatten()
            .filter_map(|v| v.as_str()).filter(|v| !v.is_empty()).collect();
        let kind = value("type");
        if mounts.len() == 1 && matches!(kind.as_str(), "part" | "disk" | "crypt" | "lvm" | "raid1" | "raid0" | "raid5" | "raid6" | "raid10") {
            let mount = mounts[0];
            if mount == "/" || user_mount(mount) {
                let label = value("label");
                let name = if mount == "/" { host.to_string() }
                    else if !label.is_empty() { label }
                    else { Path::new(mount).file_name().and_then(|v| v.to_str()).unwrap_or(mount).to_string() };
                let space = match (node["fsavail"].as_u64(),node["fssize"].as_u64()) {
                    (Some(free),Some(total)) if total > 0 && free <= total => Some((free,total)), _ => None,
                };
                let volume = Volume { name, mount: mount.to_string(), device: value("path"),
                    uuid:value("uuid"), major_minor:value("maj:min"), space };
                if !result.iter().any(|v| v.mount == volume.mount) { result.push(volume); }
            }
        }
        if let Some(children) = node["children"].as_array() { for child in children { scan(child,host,result); } }
    }
    let mut result = Vec::new();
    if let Some(devices) = json["blockdevices"].as_array() {
        for node in devices { scan(node,host,&mut result); }
    }
    result.sort_by(|a,b| (a.mount != "/", &a.name).cmp(&(b.mount != "/", &b.name)));
    Ok(result)
}

#[cfg(target_os = "linux")]
pub(crate) fn host_name() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_else(|_| "This Machine".into());
    host.trim().split('-').next().filter(|s| !s.is_empty()).unwrap_or("This Machine").to_uppercase()
}

#[cfg(target_os = "linux")]
pub(crate) fn volumes() -> Vec<Volume> {
    let hostname = host_name();
    let mut values = std::process::Command::new("lsblk")
        .args(["-J","-b","-o","PATH,TYPE,LABEL,UUID,MAJ:MIN,MOUNTPOINTS,FSAVAIL,FSSIZE"])
        .output().ok().filter(|o| o.status.success())
        .and_then(|o| parse_volumes(&String::from_utf8_lossy(&o.stdout),&hostname).ok()).unwrap_or_default();
    // The OS root is always navigable even on a non-block root (e.g. overlay).
    if !values.iter().any(|v| v.mount == "/") && Path::new("/").is_dir() {
        values.insert(0,Volume{name:hostname,mount:"/".into(),device:String::new(),uuid:String::new(),major_minor:String::new(),space:None});
    }
    values
}

#[cfg(target_os = "linux")]
pub(crate) fn unmount(expected: &Volume) -> Result<(),String> {
    if !expected.can_unmount() || !volumes().iter().any(|v| v.can_unmount() && expected.same_attachment(v)) {
        return Err("Volume changed or is not eligible for safe unmount".into());
    }
    let result=std::process::Command::new("udisksctl").args(["unmount","--block-device",&expected.device,"--no-user-interaction"])
        .output().map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).trim().to_string());
    }
    if volumes().iter().any(|v| expected.same_attachment(v)) { return Err("Volume is still mounted".into()); }
    Ok(())
}

#[cfg(target_os="linux")]
#[derive(Debug,PartialEq,Eq)]
pub(crate) struct TerminalLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub directory: std::path::PathBuf,
}

#[cfg(target_os="linux")]
pub(crate) fn terminal_launch(directory:&Path, emulator:&str)->Option<TerminalLaunch>{
    if !directory.is_absolute(){return None;}
    let path=directory.to_str()?.to_string();
    let args=match emulator{
        "ptyxis"=>vec!["--new-window".into(),"--working-directory".into(),path],
        "gnome-terminal"=>vec!["--working-directory".into(),path],
        "xfce4-terminal"=>vec!["--working-directory".into(),path],
        "konsole"=>vec!["--workdir".into(),path],
        _=>Vec::new(),
    };
    Some(TerminalLaunch{program:"x-terminal-emulator".into(),args,directory:directory.to_path_buf()})
}

#[cfg(all(test,target_os="linux"))]
#[test]
fn terminal_uses_exact_directory_without_shell_interpolation(){
    let path=Path::new("/tmp/folder with spaces;$not-a-command");
    let plan=terminal_launch(path,"ptyxis").unwrap();
    assert_eq!(plan.directory,path);
    assert_eq!(plan.args,vec!["--new-window","--working-directory",path.to_str().unwrap()]);
    assert!(terminal_launch(Path::new("relative"),"ptyxis").is_none());
    for (program, flag) in [("gnome-terminal","--working-directory"),("xfce4-terminal","--working-directory"),("konsole","--workdir")] {
        let plan=terminal_launch(path,program).unwrap();
        assert_eq!(plan.program,"x-terminal-emulator");
        assert_eq!(plan.args,vec![flag,path.to_str().unwrap()]);
        assert_eq!(plan.directory,path);
    }
    let fallback=terminal_launch(path,"other").unwrap();
    assert!(fallback.args.is_empty());
    assert_eq!(fallback.directory,path);
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    const SAMPLE: &str = r#"{"blockdevices":[
      {"path":"/dev/nvme0n1p2","type":"part","uuid":"root","maj:min":"259:2","mountpoints":["/"],"fsavail":104,"fssize":200},
      {"path":"/dev/nvme0n1p1","type":"part","uuid":"efi","maj:min":"259:1","mountpoints":["/boot/efi"]},
      {"path":"/dev/loop0","type":"loop","uuid":null,"maj:min":"7:0","mountpoints":["/snap/test"]},
      {"path":"/dev/sda1","type":"part","label":"TTG-HDD-500","uuid":"data","maj:min":"8:1","mountpoints":["/run/media/kratos/TTG-HDD-500"],"fsavail":50,"fssize":100},
      {"path":"/dev/sdb1","type":"part","label":"Multiple","uuid":"multi","maj:min":"8:17","mountpoints":["/","/media/test"]},
      {"path":"/dev/sdc1","type":"part","uuid":"other","maj:min":"8:33","mountpoints":[null]}
    ]}"#;
    #[cfg(target_os = "linux")]
    #[test]
    fn machine_root_first_and_only_mounted_data_is_ejectable() {
        let volumes = parse_volumes(SAMPLE, "KRATOS").unwrap();
        assert_eq!(volumes.len(), 2);
        assert_eq!((&volumes[0].name[..], &volumes[0].mount[..]), ("KRATOS", "/"));
        assert!(!volumes[0].can_unmount());
        assert_eq!(volumes[1].name, "TTG-HDD-500");
        assert!(volumes[1].can_unmount());
        assert_eq!(volumes[1].space, Some((50,100)));
        let mut changed = volumes[1].clone();
        changed.uuid = "other".into();
        assert!(!volumes[1].same_attachment(&changed));
    }
    #[test]
    fn never_trim_real_names_or_dotfile_when_showing_extensions() {
        assert_eq!(display_name("hello.tar.gz", false, false), "hello.tar");
        assert_eq!(display_name(".bashrc", false, false), ".bashrc");
        assert_eq!(display_name("folder.ext", true, false), "folder.ext");
        assert_eq!(display_name("hello.txt", false, true), "hello.txt");
    }
}

#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Volume {
    pub name: String,
    pub mount: String,
    guid: String,
    drive_type: u32,
    system: bool,
    pub space: Option<(u64,u64)>,
}
#[cfg(windows)]
impl Volume {
    pub(crate) fn is_system(&self) -> bool { self.system }
    pub(crate) fn can_unmount(&self) -> bool {
        !self.system && self.drive_type == 2 && !self.guid.is_empty()
    }
    fn same_attachment(&self, other: &Self) -> bool {
        self.mount.eq_ignore_ascii_case(&other.mount)
            && self.guid.eq_ignore_ascii_case(&other.guid) && self.drive_type == other.drive_type
    }
}
#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_volume(name: &str, mount: &str) -> Option<Volume> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW,GetVolumeNameForVolumeMountPointW,GetDiskFreeSpaceExW};
    let bytes=mount.as_bytes();
    if bytes.len()!=3 || !bytes[0].is_ascii_alphabetic() || bytes[1]!=b':' || bytes[2]!=b'\\' {return None;}
    let wide=HSTRING::from(mount);
    let drive_type=unsafe {GetDriveTypeW(&wide)};
    let mut id=[0u16; 128];
    let guid=if unsafe {GetVolumeNameForVolumeMountPointW(&wide,&mut id)}.is_ok() {
      String::from_utf16_lossy(&id[..id.iter().position(|c|*c==0).unwrap_or(id.len())])
    }else{String::new()};
    let (mut free,mut total)=(0u64,0u64);
    let space=if unsafe {GetDiskFreeSpaceExW(&wide,Some(&mut free),Some(&mut total),None)}.is_ok() && total>0 && free<=total {Some((free,total))} else {None};
    // If SystemDrive is unavailable, refuse all eject eligibility.
    let system=std::env::var("SystemDrive").map_or(true,|s|mount.trim_end_matches('\\').eq_ignore_ascii_case(&s));
    Some(Volume{name:name.into(),mount:mount.into(),guid,drive_type,system,space})
}
#[cfg(windows)]
pub(crate) fn windows_volumes(drives: &[super::places::Place]) -> Vec<Volume> {
    drives.iter().filter_map(|p|windows_volume(&p.name,p.path.as_deref()?)).collect()
}
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn unmount(expected: &Volume) -> Result<(),String> {
    use windows::core::{HSTRING,PCWSTR,w};
    use windows::Win32::System::Com::{CoInitializeEx,COINIT_APARTMENTTHREADED,CoUninitialize};
    use windows::Win32::UI::{Shell::ShellExecuteW,WindowsAndMessaging::SW_SHOWNORMAL};
    if !expected.can_unmount() {return Err("Not an eligible removable volume".into());}
    let current=windows_volume(&expected.name,&expected.mount).ok_or("Volume no longer present")?;
    if !current.can_unmount() || !expected.same_attachment(&current) {return Err("Volume attachment changed".into());}
    // Ask Windows Shell to perform the device's supported eject verb. Never force a
    // dismount: Windows may veto busy devices, and unsupported verbs fail closed.
    let com=unsafe {CoInitializeEx(None,COINIT_APARTMENTTHREADED)}.is_ok();
    let result=unsafe {ShellExecuteW(None,w!("eject"),&HSTRING::from(&current.mount),PCWSTR::null(),PCWSTR::null(),SW_SHOWNORMAL)};
    if com {unsafe {CoUninitialize()};}
    if result.0 as isize <=32 {return Err("Windows did not accept safe eject".into());}
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if windows_volume(&expected.name,&expected.mount).is_none_or(|v|!v.same_attachment(expected)) {return Ok(());}
    }
    Err("Windows has not confirmed removal; wait for its safe-removal notification".into())
}
#[cfg(all(test,windows))]
mod windows_tests {
    use super::*;
    #[test]
    fn system_fixed_and_unidentified_volumes_are_not_ejectable() {
        let mut v=Volume{name:"USB".into(),mount:"E:\\".into(),guid:"volume-guid".into(),drive_type:2,system:false,space:None};
        assert!(v.can_unmount());v.system=true;assert!(!v.can_unmount());v.system=false;v.drive_type=3;assert!(!v.can_unmount());v.drive_type=2;
        let mut next=v.clone();next.guid="different".into();assert!(!v.same_attachment(&next));
        v.guid.clear();assert!(!v.can_unmount());
    }
}
