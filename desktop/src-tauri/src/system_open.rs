use std::path::Path;

pub fn open_in_os(target: &Path, reveal: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::open(target, reveal)
    }
    #[cfg(not(windows))]
    {
        let _ = (target, reveal);
        Err("当前平台暂不支持系统打开".into())
    }
}

#[cfg(windows)]
mod windows {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Path, Prefix};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::{
        Common::ITEMIDLIST, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
        SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    struct OpenTarget {
        path: Vec<u16>,
        select_file: bool,
    }

    fn prepare_target(target: &Path, reveal: bool) -> Result<OpenTarget, String> {
        let metadata = target
            .metadata()
            .map_err(|error| format!("无法访问目标文件或文件夹：{error}"))?;
        let absolute = target
            .canonicalize()
            .map_err(|error| format!("无法定位目标路径：{error}"))?;
        let mut path: Vec<u16> = absolute.as_os_str().encode_wide().collect();
        // Shell parsing rejects the Win32 I/O prefix, including on paths longer than MAX_PATH.
        if let Some(Component::Prefix(prefix)) = absolute.components().next() {
            match prefix.kind() {
                Prefix::VerbatimDisk(_) => {
                    path.drain(..4);
                }
                Prefix::VerbatimUNC(_, _) => {
                    path.splice(..8, [b'\\' as u16; 2]);
                }
                _ => {}
            }
        }
        path.push(0);
        Ok(OpenTarget {
            path,
            select_file: reveal && metadata.is_file(),
        })
    }

    fn shell_result(result: i32, action: &str) -> Result<(), String> {
        if result < 0 {
            Err(format!("{action}（Windows 错误 0x{:08X}）", result as u32))
        } else {
            Ok(())
        }
    }

    struct ComApartment;
    impl ComApartment {
        fn new() -> Result<Self, String> {
            // HTTP workers have no COM apartment. Keep it alive until Shell work completes.
            let result = unsafe {
                CoInitializeEx(
                    null(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            shell_result(result, "无法初始化 Windows 文件操作")?;
            Ok(Self)
        }
    }
    impl Drop for ComApartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    struct ShellItem(*mut ITEMIDLIST);
    impl ShellItem {
        fn parse(path: &[u16]) -> Result<Self, String> {
            let mut item = null_mut();
            let result =
                unsafe { SHParseDisplayName(path.as_ptr(), null_mut(), &mut item, 0, null_mut()) };
            shell_result(result, "无法解析目标文件的位置")?;
            if item.is_null() {
                return Err("未找到目标文件的位置".into());
            }
            Ok(Self(item))
        }
    }
    impl Drop for ShellItem {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(self.0.cast()) };
        }
    }

    pub(super) fn open(target: &Path, reveal: bool) -> Result<(), String> {
        let target = prepare_target(target, reveal)?;
        let _apartment = ComApartment::new()?;
        if target.select_file {
            let item = ShellItem::parse(&target.path)?;
            // With cidl=0, the absolute file PIDL opens its parent and selects the file.
            let result = unsafe { SHOpenFolderAndSelectItems(item.0, 0, null(), 0) };
            shell_result(result, "无法打开文件所在文件夹")
        } else {
            // A path is passed as data, never through cmd/start or Explorer switch parsing.
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpFile: target.path.as_ptr(),
                nShow: SW_SHOWNORMAL,
                ..Default::default()
            };
            if unsafe { ShellExecuteExW(&mut info) } == 0 {
                Err(format!(
                    "无法调用系统应用打开：{}",
                    std::io::Error::last_os_error()
                ))
            } else {
                Ok(())
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::ffi::OsString;
        use std::fs;
        use std::os::windows::ffi::OsStringExt;
        use std::time::{SystemTime, UNIX_EPOCH};
        use windows_sys::Win32::UI::Shell::{GPFIDL_DEFAULT, SHGetPathFromIDListEx};

        #[test]
        fn reveal_preserves_the_exact_file_through_windows_shell_parsing() {
            let root = std::env::temp_dir().join(format!(
                "青简文件定位 (中文 空格)&%,_{}_{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&root).unwrap();
            let file = root.join("第 1 章,故事 (完结)&%PATH%#📖.txt");
            fs::write(&file, "正文").unwrap();
            let canonical = file.canonicalize().unwrap();
            assert!(canonical.as_os_str().to_string_lossy().starts_with(r"\\?\"));
            let _apartment = ComApartment::new().unwrap();
            let deep = root.join("长目录".repeat(30)).join("嵌套目录".repeat(25));
            fs::create_dir_all(&deep).unwrap();
            let long_file = deep.join("长路径小说 第 2 章.txt");
            fs::write(&long_file, "长路径正文").unwrap();
            assert!(long_file.as_os_str().encode_wide().count() > 260);
            for input in [&file, &canonical, &long_file] {
                let target = prepare_target(input, true).unwrap();
                assert!(target.select_file);
                let item = ShellItem::parse(&target.path).unwrap();
                let mut buffer = vec![0; 32768];
                assert_ne!(
                    unsafe {
                        SHGetPathFromIDListEx(
                            item.0,
                            buffer.as_mut_ptr(),
                            buffer.len() as u32,
                            GPFIDL_DEFAULT,
                        )
                    },
                    0
                );
                let end = buffer.iter().position(|&c| c == 0).unwrap();
                let restored = std::path::PathBuf::from(OsString::from_wide(&buffer[..end]));
                assert_eq!(
                    restored.canonicalize().unwrap(),
                    input.canonicalize().unwrap()
                );
            }
            assert!(!prepare_target(&file, false).unwrap().select_file);
            assert!(!prepare_target(&root, true).unwrap().select_file);
            fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn missing_target_is_reported_before_any_shell_window_can_open() {
            let missing = std::env::temp_dir().join(format!(
                "qingjian_missing_{}_{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            for reveal in [false, true] {
                assert!(open(&missing, reveal).unwrap_err().contains("无法访问目标"));
            }
        }
    }
}
