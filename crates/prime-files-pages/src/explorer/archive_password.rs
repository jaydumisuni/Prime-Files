use std::io::{Read, Seek, Write};

pub(crate) const REQUIRED: &str = "Archive password required";
pub(crate) const REJECTED: &str = "Incorrect password or damaged encrypted archive";

/// Native ZIP decryption. Read through EOF, as ZipCrypto's one-byte
/// header check is not enough; the reader verifies CRC and AES HMAC.
pub(crate) fn decrypt_zip_member<R: Read+Seek>(
    zip:&mut zip::ZipArchive<R>, index:usize, password:&[u8],
    out:&mut impl Write, cancelled:impl Fn()->bool,
)->Result<(),String> {
    if cancelled() {return Err("Extraction cancelled".into());}
    let mut entry=zip.by_index_decrypt(index,password).map_err(|error|match error {
        zip::result::ZipError::UnsupportedArchive(_)=>"Encrypted ZIP compression method or encryption is unsupported".to_owned(),
        _=>REJECTED.to_owned(),
    })?;
    let expected=entry.size();
    // ZIP 2.6.1's AES reader skips the final authentication read when its
    // encrypted data stream is empty. Do not claim authenticity in that case.
    // Legacy ZipCrypto empty stored members also lack useful CRC confirmation.
    if expected==0 && entry.compression()==zip::CompressionMethod::Stored {
        return Err("Encrypted empty stored member cannot be integrity-verified".into());
    }
    let mut buffer=vec![0u8;128*1024];
    let mut written=0u64;
    loop {
        if cancelled() {return Err("Extraction cancelled".into());}
        let count=entry.read(&mut buffer).map_err(|_|REJECTED.to_owned())?;
        if count==0 {break;}
        written=written.checked_add(count as u64).ok_or(REJECTED)?;
        if written>expected {return Err(REJECTED.into());}
        out.write_all(&buffer[..count]).map_err(|e|e.to_string())?;
    }
    if written!=expected {return Err(REJECTED.into());}
    out.flush().map_err(|e|e.to_string())?;
    Ok(())
}

/// The qualified 7-Zip/unrar console backends accept a password line on
/// redirected stdin when the no-password flag is omitted. Never use argv,
/// environment variables, shell strings, or temporary password files.
pub(crate) fn run_decoder(command:&mut std::process::Command,password:Option<&[u8]>,cancelled:impl Fn()->bool)->Result<std::process::Output,String> {
    let Some(password)=password else {
        return command.output().map_err(|e|e.to_string());
    };
    if cancelled(){return Err("Extraction cancelled".into());}
    if password.contains(&b'\n') || password.contains(&b'\r') || password.contains(&0) {
        return Err("This archive decoder cannot accept line breaks or NUL in a password".into());
    }
    command.stdin(std::process::Stdio::piped());
    let mut child=command.spawn().map_err(|e|e.to_string())?;
    if let Some(mut input)=child.stdin.take() {
        // A decoder may exit before requesting the password (e.g. corrupt
        // archive). Its exit status, not a broken stdin pipe, is authoritative.
        let _=input.write_all(password).and_then(|_|input.write_all(b"\n"));
    }
    // Drain both pipes while polling only the owned subprocess. This gives
    // cancellation a real exit instead of waiting for a large member to finish.
    let stdout=child.stdout.take().map(|mut pipe|std::thread::spawn(move||{
        let mut bytes=Vec::new(); pipe.read_to_end(&mut bytes).map(|_|bytes)
    }));
    let stderr=child.stderr.take().map(|mut pipe|std::thread::spawn(move||{
        let mut bytes=Vec::new(); pipe.read_to_end(&mut bytes).map(|_|bytes)
    }));
    let mut stopped=false;
    let status=loop {
        if cancelled() {
            stopped=true;
            let _=child.kill();
            break child.wait();
        }
        match child.try_wait() {
            Ok(Some(status))=>break Ok(status),
            Ok(None)=>std::thread::sleep(std::time::Duration::from_millis(40)),
            Err(error)=>{let _=child.kill();let _=child.wait();break Err(error);}
        }
    };
    fn drain(pipe:Option<std::thread::JoinHandle<std::io::Result<Vec<u8>>>>)->Result<Vec<u8>,String>{
        match pipe {Some(pipe)=>pipe.join().map_err(|_|"Archive decoder output failed")?.map_err(|_|"Archive decoder output failed".into()),None=>Ok(Vec::new())}
    }
    let stdout=drain(stdout);
    let stderr=drain(stderr);
    if stopped {return Err("Extraction cancelled".into());}
    Ok(std::process::Output{status:status.map_err(|_|"Archive decoder failed")?,stdout:stdout?,stderr:stderr?})
}

pub(crate) fn decoder_requests_password(output:&std::process::Output)->bool {
    let text=format!("{} {}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr)).to_ascii_lowercase();
    text.contains("wrong password") || text.contains("password required") || text.contains("enter password")
}

pub(crate) fn listing_contains_encrypted_member(text:&str)->bool {
    text.lines().any(|line|{
        let line=line.trim();
        line=="Encrypted = +" || line.strip_prefix("Flags:").is_some_and(|flags|flags.split_whitespace().any(|flag|flag=="encrypted"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    const FIXTURE: &[u8] = b"disposable-fixture-password-20261224";
    const LEGACY: &[u8] = include_bytes!("archive_fixtures/zipcrypto.zip");
    fn aes() -> Vec<u8> {
        let mut writer=zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options=zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .with_aes_encryption(zip::AesMode::Aes256, std::str::from_utf8(FIXTURE).unwrap());
        writer.start_file("member.txt",options).unwrap();
        writer.write_all(&vec![b'Z'; 200_000]).unwrap();
        writer.finish().unwrap().into_inner()
    }
    #[test]
    fn legacy_zipcrypto_correct_password_checks_crc() {
        let mut zip=zip::ZipArchive::new(Cursor::new(LEGACY)).unwrap();
        let mut output=Vec::new();
        decrypt_zip_member(&mut zip,0,FIXTURE,&mut output,||false).unwrap();
        assert_eq!(output,b"legacy zipcrypto fixture\n".repeat(32));
    }
    #[test]
    fn aes256_authenticates_entire_member_and_decompresses() {
        let mut zip=zip::ZipArchive::new(Cursor::new(aes())).unwrap();
        let mut output=Vec::new();
        decrypt_zip_member(&mut zip,0,FIXTURE,&mut output,||false).unwrap();
        assert_eq!(output,vec![b'Z';200_000]);
    }
    #[test]
    fn wrong_password_rejected_for_both_formats() {
        for bytes in [LEGACY.to_vec(),aes()] {
            let mut zip=zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
            let mut output=Vec::new();
            assert_eq!(decrypt_zip_member(&mut zip,0,b"known-wrong-fixture",&mut output,||false),Err(REJECTED.into()));
        }
    }
    #[test]
    fn aes_authentication_tamper_is_rejected() {
        let mut bytes=aes();
        let mut archive=zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let entry=archive.by_index_raw(0).unwrap();
        let last=(entry.data_start()+entry.compressed_size()-1) as usize;
        drop(entry);drop(archive);
        bytes[last]^=1;
        let mut zip=zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut output=Vec::new();
        assert_eq!(decrypt_zip_member(&mut zip,0,FIXTURE,&mut output,||false),Err(REJECTED.into()));
    }
    #[test]
    fn external_list_marks_encryption_without_treating_names_as_flags() {
        assert!(listing_contains_encrypted_member("Path = foo.txt\nEncrypted = +\n"));
        assert!(listing_contains_encrypted_member("Flags: encrypted solid\n"));
        assert!(!listing_contains_encrypted_member("Path = Encrypted = +\nFlags: solid\n"));
    }

    #[test]
    fn encrypted_empty_stored_member_is_not_falsely_authenticated() {
        let mut writer=zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts=zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .with_aes_encryption(zip::AesMode::Aes256,std::str::from_utf8(FIXTURE).unwrap());
        writer.start_file("empty",opts).unwrap();
        let mut zip=zip::ZipArchive::new(Cursor::new(writer.finish().unwrap().into_inner())).unwrap();
        let mut output=Vec::new();
        assert!(decrypt_zip_member(&mut zip,0,FIXTURE,&mut output,||false).is_err());
        assert!(output.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn external_decoder_cancel_reaps_owned_child() {
        let calls=std::cell::Cell::new(0);
        let mut decoder=std::process::Command::new("/bin/sh");
        decoder.args(["-c","exec sleep 10"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let began=std::time::Instant::now();
        let result=run_decoder(&mut decoder,Some(FIXTURE),||{
            calls.set(calls.get()+1);
            calls.get()>1
        });
        assert_eq!(result.unwrap_err(),"Extraction cancelled");
        assert!(began.elapsed()<std::time::Duration::from_secs(2));
    }

    #[test]
    fn cancel_stops_before_any_output() {
        let mut zip=zip::ZipArchive::new(Cursor::new(aes())).unwrap();
        let mut output=Vec::new();
        assert_eq!(decrypt_zip_member(&mut zip,0,FIXTURE,&mut output,||true),Err("Extraction cancelled".into()));
        assert!(output.is_empty());
    }
}
