/*
 * Copyright © 2018, Steve Smith <tarkasteve@gmail.com>
 *
 * This program is free software: you can redistribute it and/or
 * modify it under the terms of the GNU General Public License version
 * 3 as published by the Free Software Foundation.
 *
 * This program is distributed in the hope that it will be useful, but
 * WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU
 * General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

use std::fs::{self, create_dir_all, remove_file, set_permissions, write, File, FileTimes, Permissions};
use std::os::unix::fs::{chown, symlink, PermissionsExt, MetadataExt};
use std::os::unix::net::UnixListener;
use cfg_if::cfg_if;
use test_case::test_case;

mod util;
use crate::util::*;

#[test]
fn basic_help() {
    let out = run(&["--help"]).unwrap();

    assert!(out.status.success());

    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("Usage: xcp [OPTIONS] [PATHS]..."));
}

#[test]
fn no_args() {
    let out = run(&[]).unwrap();

    assert!(!out.status.success());
    assert!(out.status.code().unwrap() == 1);

    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Insufficient arguments"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn source_missing(drv: &str) {
    let out = run(&["--driver", drv, "/this/should/not/exist", "/dev/null"]).unwrap();

    assert!(!out.status.success());
    assert!(out.status.code().unwrap() == 1);

    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Source does not exist, or perhaps"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn source_broken_symlink(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("broken-symlink");
    let dest_path = dir.path().join("broken-symlink-copy");
    symlink("/this/should/not/exist", &source_path).unwrap();

    let out = run(&["--driver", drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    assert!(files_match(&source_path, &dest_path));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn source_symlink(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_file = dir.path().join("file.txt");
    let source_link = dir.path().join("link.txt");
    create_file(&source_file, "orig").unwrap();
    symlink("file.txt", &source_link).unwrap();
    let dest = dir.path().join("dest");

    let out = run(&[
        "--driver", drv,
        source_link.to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(files_match(&source_link, &dest));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn source_symlink_deref(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_file = dir.path().join("file.txt");
    let source_link = dir.path().join("link.txt");
    create_file(&source_file, "orig").unwrap();
    symlink("file.txt", &source_link).unwrap();
    let dest = dir.path().join("dest");

    let out = run(&[
        "--driver", drv,
        "--dereference",
        source_link.to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    // The destination should make the `source_file` that the `source_link` (the thing we gave to
    // xcp) points at.
    assert!(files_match(&source_file, &dest));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn source_missing_globbed(drv: &str) {
    let out = run(&[
        "--driver",
        drv,
        "-g",
        "/this/should/not/exist/*.txt",
        "/dev/null",
    ])
    .unwrap();

    assert!(!out.status.success());
    assert!(out.status.code().unwrap() == 1);

    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("No source files found"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dest_file_exists(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");

    {
        File::create(&source_path).unwrap();
        File::create(&dest_path).unwrap();
    }
    let out = run(&[
        "--driver",
        drv,
        "--no-clobber",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Destination file exists"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn mix_noclobber_force(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");

    {
        File::create(&source_path).unwrap();
        File::create(&dest_path).unwrap();
    }
    let out = run(&[
        "--driver",
        drv,
        "--force",
        "--no-clobber",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--force and --noclobber cannot be set at the same time"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn source_same_as_dest(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("dest");
    create_dir_all(&dest).unwrap();

    let out = run(&[
        "--driver", drv,
        "-rvvv",
        dest.to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Cannot copy a directory into itself"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn source_dir_same_as_dest_stub(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("dest");
    let dest_file = dest.join("file.txt");

    create_dir_all(&dest).unwrap();
    {
        File::create(&dest_file).unwrap();
    }

    let out = run(&[
        "--driver", drv,
        "-r",
        dest.to_str().unwrap(),
        dir.path().to_str().unwrap(),
    ]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Source is same as destination"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn source_file_same_as_dest_stub(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("dest");
    let dest_file = dest.join("file.txt");

    create_dir_all(&dest).unwrap();
    {
        create_file(&dest_file, "falskjdfa;lskdjfa").unwrap();
    }

    let out = run(&[
        "--driver", drv,
        "-r",
        dest.to_str().unwrap(),
        dir.path().to_str().unwrap(),
    ]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Source is same as destination"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dest_file_in_dir_exists(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");

    {
        File::create(&source_path).unwrap();
        File::create(&dest_path).unwrap();
    }

    let out = run(&[
        "--driver",
        drv,
        "--no-clobber",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Destination file exists"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn multiple_files_to_a_file(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source1_path = dir.path().join("source1.txt");
    let source2_path = dir.path().join("source2.txt");
    let dest_path = dir.path().join("dest.txt");

    {
        File::create(&source1_path).unwrap();
        File::create(&source2_path).unwrap();
        File::create(&dest_path).unwrap();
    }

    let out = run(&[
        "--driver", drv,
        source1_path.to_str().unwrap(),
        source2_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Multiple sources and destination is not a directory"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn directory_to_a_file(drv: &str) {
    let src_dir = tempdir_rel().unwrap();
    let source_file = src_dir.path().join("file.txt");

    let dir = tempdir_rel().unwrap();
    let dest_file = dir.path().join("dest.txt");

    {
        File::create(&source_file).unwrap();
        File::create(&dest_file).unwrap();
    }

    let out = run(&[
        "-r",
        "--driver", drv,
        src_dir.path().to_str().unwrap(),
        dest_file.to_str().unwrap(),
    ]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Cannot copy a directory to a file"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dest_file_exists_overwrites(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");

    {
        create_file(&source_path, "falskjdfa;lskdjfa").unwrap();
        File::create(&dest_path).unwrap();
    }
    assert!(!files_match(&source_path, &dest_path));

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(files_match(&source_path, &dest_path));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn same_file_no_overwrite(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");

    {
        create_file(&source_path, "falskjdfa;lskdjfa").unwrap();
    }

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        source_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(! out.status.success());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dest_file_exists_noclobber(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");

    {
        create_file(&source_path, "falskjdfa;lskdjfa").unwrap();
        File::create(&dest_path).unwrap();
    }
    assert!(!files_match(&source_path, &dest_path));

    let out = run(&[
        "--driver",
        drv,
        "--no-clobber",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Destination file exists"));
    assert!(!files_match(&source_path, &dest_path));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn file_copy(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn file_copy_reflink_auto(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();

    let out = run(&[
        "--driver", drv,
        "--reflink=auto",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    // Should always work, even on non-CoW FS
    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn file_copy_reflink_never(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();

    let out = run(&[
        "--driver", drv,
        "--reflink=never",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    // Should always work
    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));
}

#[cfg_attr(all(feature = "parblock", not(feature = "test_no_perms")), test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn file_copy_perms(drv: &str) {
    cfg_if! {
        if #[cfg(feature = "test_no_xattr")] {
            let fs_supports_xattr = false;
        } else {
            let fs_supports_xattr = true;
        }
    }
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();

    if fs_supports_xattr {
        xattr::set(&source_path, "user.test", b"my test").unwrap();
    }

    let mut perms = source_path.metadata().unwrap().permissions();
    perms.set_readonly(true);
    set_permissions(&source_path, perms).unwrap();

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));
    assert!(dest_path.metadata().unwrap()
        .permissions().readonly());

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    if fs_supports_xattr {
        assert_eq!(
            xattr::get(&dest_path, "user.test").unwrap().unwrap(),
            b"my test"
        );
    }
}

#[cfg_attr(all(feature = "parblock", not(feature = "test_no_perms")), test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn file_copy_no_perms(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();
    let mut perms = source_path.metadata().unwrap().permissions();
    perms.set_readonly(true);
    set_permissions(&source_path, perms).unwrap();

    let out = run(&[
        "--driver",
        drv,
        "--no-perms",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));
    assert!(!dest_path.metadata().unwrap()
        .permissions().readonly());
}


#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn file_copy_timestamps(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();

    set_time_past(&source_path).unwrap();

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));

    let smeta = source_path.metadata().unwrap();
    let dmeta = dest_path.metadata().unwrap();
    assert!(timestamps_same(&smeta.modified().unwrap(), &dmeta.modified().unwrap()));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn file_copy_no_timestamps(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();
    set_time_past(&source_path).unwrap();

    let out = run(&[
        "--driver",
        drv,
        "--no-timestamps",
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));

    let smeta = source_path.metadata().unwrap();
    let dmeta = dest_path.metadata().unwrap();
    assert!(!timestamps_same(&smeta.modified().unwrap(), &dmeta.modified().unwrap()));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn file_copy_rel(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_path, text).unwrap());
    assert!(files_match(&source_path, &dest_path));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn file_copy_multiple(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("dest");
    create_dir_all(&dest).unwrap();

    let (f1, f2) = (dir.path().join("file1.txt"), dir.path().join("file2.txt"));
    create_file(&f1, "test").unwrap();
    create_file(&f2, "test").unwrap();

    let out = run(&[
        "--driver",
        drv,
        "-vv",
        f1.to_str().unwrap(),
        f2.to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest.join("file1.txt").exists());
    assert!(dest.join("file2.txt").exists());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_empty_dir(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();

    let out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());

    assert!(dest_base.join("mydir").exists());
    assert!(dest_base.join("mydir").is_dir());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_target_directory(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();

    let out = run(&[
        "--driver",
        drv,
        "-r",
        "--target-directory",
        dest_base.to_str().unwrap(),
        source_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());

    assert!(dest_base.join("mydir").exists());
    assert!(dest_base.join("mydir").is_dir());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_all_dirs(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();
    create_dir_all(source_path.join("one/two/three/")).unwrap();

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();

    let out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());

    assert!(dest_base.join("mydir/one/two/three/").exists());
    assert!(dest_base.join("mydir/one/two/three/").is_dir());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_all_dirs_rel(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();
    create_dir_all(source_path.join("one/two/three/")).unwrap();

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();

    let out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());

    assert!(dest_base.join("mydir/one/two/three/").exists());
    assert!(dest_base.join("mydir/one/two/three/").is_dir());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_dirs_files(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();

    let mut p = source_path.clone();
    for d in ["one", "two", "three"].iter() {
        p.push(d);
        create_dir_all(&p).unwrap();
        create_file(&p.join(format!("{d}.txt")), d).unwrap();
    }

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();

    let out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());

    assert!(dest_base.join("mydir/one/one.txt").is_file());
    assert!(dest_base.join("mydir/one/two/two.txt").is_file());
    assert!(dest_base.join("mydir/one/two/three/three.txt").is_file());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(not(feature = "test_run_expensive"), ignore = "Stress test")]
fn copy_generated_tree(drv: &str) {
    // Spam some output to keep CI from timing-out (hopefully).
    println!("Generating file tree...");
    let src = gen_global_filetree(false).unwrap();

    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("target");

    println!("Running copy...");
    let out = run(&[
        "--driver", drv,
        "-r",
        src.to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();
    assert!(out.status.success());

    println!("Compare trees...");
    compare_trees(&src, &dest).unwrap();
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_dirs_overwrites(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    let source_file = source_path.join("file.txt");
    create_dir_all(&source_path).unwrap();
    create_file(&source_file, "orig").unwrap();

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();
    let dest_file = dest_base.join("mydir/file.txt");

    let mut out = run(&[
        "--driver", drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_file, "orig").unwrap());

    write(&source_file, "new content").unwrap();
    assert!(file_contains(&source_file, "new content").unwrap());

    out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_file, "new content").unwrap());
    assert!(files_match(&source_file, &dest_file));
}

#[test]
/// when source path is a dir and target is a dir,
/// using the `-no-target-directory` flag will copy the source
/// dir _onto_ the target directory, instead of _under_ the
/// target dir (default behavior)
fn copy_dirs_overwrites_no_target_dir() {
    // First pass default behavior
    {
        let dir = tempdir_rel().unwrap();

        let source_path = dir.path().join("mydir");
        let source_file = source_path.join("file.txt");
        create_dir_all(&source_path).unwrap();
        create_file(&source_file, "orig").unwrap();

        let dest_base = dir.path().join("dest");
        create_dir_all(&dest_base).unwrap();
        let dest_file = dest_base.join("mydir/file.txt");

        let out = run(&[
            "-r",
            source_path.to_str().unwrap(),
            dest_base.to_str().unwrap(),
        ])
        .unwrap();

        assert!(out.status.success());
        assert!(file_contains(&dest_file, "orig").unwrap());
    }

    // Second pass `no target directory`
    {
        let dir = tempdir_rel().unwrap();

        let source_path = dir.path().join("mydir");
        let source_file = source_path.join("file.txt");
        create_dir_all(&source_path).unwrap();
        create_file(&source_file, "new content").unwrap();

        let dest_base = dir.path().join("dest");
        create_dir_all(&dest_base).unwrap();
        let dest_file = dest_base.join("file.txt");

        let out = run(&[
            "-r",
            "-T", //-no-target-directory
            source_path.to_str().unwrap(),
            dest_base.to_str().unwrap(),
        ])
        .unwrap();

        assert!(out.status.success());
        assert!(file_contains(&dest_file, "new content").unwrap());
    }
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dir_copy_to_nonexistent_is_rename(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    let source_file = source_path.join("file.txt");
    create_dir_all(&source_path).unwrap();
    create_file(&source_file, "orig").unwrap();

    let dest_base = dir.path().join("dest");
    let dest_file = dest_base.join("file.txt");

    let out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest_file.exists());
    assert!(file_contains(&dest_file, "orig").unwrap());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dir_overwrite_with_noclobber(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    let source_file = source_path.join("file.txt");
    create_dir_all(&source_path).unwrap();
    create_file(&source_file, "orig").unwrap();

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();
    let dest_file = dest_base.join("mydir/file.txt");

    let mut out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_file, "orig").unwrap());
    assert!(files_match(&source_file, &dest_file));

    write(&source_file, "new content").unwrap();
    assert!(file_contains(&source_file, "new content").unwrap());

    out = run(&[
        "--driver",
        drv,
        "-r",
        "--no-clobber",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn dir_copy_containing_symlinks(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    let source_file = source_path.join("file.txt");
    let source_rlink = source_path.join("link.txt");
    create_dir_all(&source_path).unwrap();
    create_file(&source_file, "orig").unwrap();
    symlink("file.txt", source_rlink).unwrap();
    symlink("/etc/hosts", source_path.join("hosts")).unwrap();

    let dest_base = dir.path().join("dest");
    let dest_file = dest_base.join("file.txt");
    let dest_rlink = dest_base.join("link.txt");

    let out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest_file.exists());
    assert!(dest_rlink
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(dest_base
        .join("hosts")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dir_copy_with_hidden_dir(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir/.hidden");
    let source_file = source_path.join("file.txt");
    create_dir_all(&source_path).unwrap();
    create_file(&source_file, "orig").unwrap();

    let dest_base = dir.path().join("dest/.hidden");
    let dest_file = dest_base.join("file.txt");

    let out = run(&[
        "--driver",
        drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest_file.exists());
    assert!(file_contains(&dest_file, "orig").unwrap());
    assert!(files_match(&source_file, &dest_file));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn dir_with_gitignore(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();

    let source_file = source_path.join("file.txt");
    create_file(&source_file, "file content").unwrap();

    let ignore_file = source_path.join(".gitignore");
    create_file(&ignore_file, "/.ignored\n").unwrap();

    let ignored_path = dir.path().join("mydir/.ignored");
    let ignored_file = ignored_path.join("file.txt");
    create_dir_all(&ignored_path).unwrap();
    create_file(&ignored_file, "ignored content").unwrap();

    let hidden_path = dir.path().join("mydir/.hidden");
    let hidden_file = hidden_path.join("file.txt");
    create_dir_all(&hidden_path).unwrap();
    create_file(&hidden_file, "hidden content").unwrap();

    let dest_base = dir.path().join("dest");

    let out = run(&[
        "--driver",
        drv,
        "-r",
        "--gitignore",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest_base.join("file.txt").exists());
    assert!(dest_base.join(".gitignore").exists());

    assert!(!dest_base.join(".ignored").exists());

    assert!(dest_base.join(".hidden").exists());
    assert!(dest_base.join(".hidden/file.txt").exists());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_with_glob(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("dest");
    create_dir_all(&dest).unwrap();

    let (f1, f2) = (dir.path().join("file1.txt"), dir.path().join("file2.txt"));
    create_file(&f1, "test").unwrap();
    create_file(&f2, "test").unwrap();

    let out = run(&[
        "--driver",
        drv,
        "--glob",
        dir.path().join("file*.txt").to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest.join("file1.txt").exists());
    assert!(dest.join("file2.txt").exists());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_pattern_no_glob(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("dest");
    create_dir_all(&dest).unwrap();

    let f1 = dir.path().join("a [b] c.txt");
    create_file(&f1, "test").unwrap();

    let out = run(&[
        "--driver",
        drv,
        dir.path().join("a [b] c.txt").to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest.join("a [b] c.txt").exists());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn glob_pattern_error(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let dest = dir.path().join("dest");
    create_dir_all(&dest).unwrap();

    let (f1, f2) = (dir.path().join("file1.txt"), dir.path().join("file2.txt"));
    create_file(&f1, "test").unwrap();
    create_file(&f2, "test").unwrap();

    let out = run(&[
        "--driver",
        drv,
        "--glob",
        dir.path().join("file***.txt").to_str().unwrap(),
        dest.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Pattern syntax error"));
}

#[cfg_attr(all(feature = "parblock", not(feature = "test_no_sockets")), test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_sockets", ignore = "No FS support")]
fn test_socket_file(drv: &str) {

    let dir = tempdir_rel().unwrap();
    let from = dir.path().join("from.sock");
    let to = dir.path().join("to.sock");

    let _sock = UnixListener::bind(&from).unwrap();
    let ftype = from.metadata().unwrap().file_type();
    assert!(!ftype.is_file() && !ftype.is_dir() && !ftype.is_symlink());

    let out = run(&[
        "--driver", drv,
        from.to_str().unwrap(),
        to.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());

    assert!(to.exists());
    let ftype = to.metadata().unwrap().file_type();
    assert!(!ftype.is_file() && !ftype.is_dir() && !ftype.is_symlink());
}

#[cfg_attr(all(feature = "parblock", not(feature = "test_no_sockets")), test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_sockets", ignore = "No FS support")]
fn test_sockets_dir(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let src_dir = dir.path().join("fromdir");
    create_dir_all(&src_dir).unwrap();

    let from = src_dir.join("from.sock");
    let _sock = UnixListener::bind(&from).unwrap();
    let ftype = from.metadata().unwrap().file_type();
    assert!(!ftype.is_file() && !ftype.is_dir() && !ftype.is_symlink());

    let to_dir = dir.path().join("todir");
    let to = to_dir.join("from.sock");

    let out = run(&[
        "--driver", drv,
        "-r",
        src_dir.to_str().unwrap(),
        to_dir.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());

    assert!(to.exists());
    let ftype = to.metadata().unwrap().file_type();
    assert!(!ftype.is_file() && !ftype.is_dir() && !ftype.is_symlink());
}

#[cfg_attr(all(feature = "parblock", not(feature = "test_no_perms")), test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
#[cfg_attr(feature = "test_no_root", ignore = "Not root compatible")]
fn unreadable_file_error(drv: &str) {
    if rustix::process::geteuid() == rustix::process::Uid::ROOT {
        return; // root bypasses read-permission checks
    }
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");
    let text = "This is a test file.";

    create_file(&source_path, text).unwrap();

    let perms = Permissions::from_mode(0o0);
    set_permissions(&source_path, perms).unwrap();

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
}

#[cfg_attr(all(feature = "parblock", not(feature = "test_no_perms")), test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
#[cfg_attr(feature = "test_no_root", ignore = "Not root compatible")]
fn dest_file_exists_not_writable(drv: &str) {
    if rustix::process::geteuid() == rustix::process::Uid::ROOT {
        return; // root bypasses write-permission checks
    }
    let dir = tempdir_rel().unwrap();
    let source_path = dir.path().join("source.txt");
    let dest_path = dir.path().join("dest.txt");

    {
        create_file(&source_path, "falskjdfa;lskdjfa").unwrap();
        File::create(&dest_path).unwrap();
    }
    set_permissions(&dest_path, Permissions::from_mode(0o0)).unwrap();

    let out = run(&[
        "--driver",
        drv,
        source_path.to_str().unwrap(),
        dest_path.to_str().unwrap(),
    ])
    .unwrap();

    assert!(!out.status.success());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn copy_dirs_backup(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    let source_file = source_path.join("file.txt");
    create_dir_all(&source_path).unwrap();
    create_file(&source_file, "orig").unwrap();

    let dest_base = dir.path().join("dest");
    create_dir_all(&dest_base).unwrap();
    let dummy = dest_base.join("mydir/dummy_dir"); // Non-file member test
    create_dir_all(&dummy).unwrap();
    let dest_file = dest_base.join("mydir/file.txt");

    let mut out = run(&[
        "--driver", drv,
        "-r",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_file, "orig").unwrap());

    // -- //

    out = run(&[
        "--driver", drv,
        "-r",
        "--backup=auto",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();
    assert!(out.status.success());

    let backup1 = dest_base.join("mydir/file.txt.~1~");
    assert!(!backup1.exists());

    write(&source_file, "new content").unwrap();
    assert!(file_contains(&source_file, "new content").unwrap());

    out = run(&[
        "--driver", drv,
        "-r",
        "--backup=numbered",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_file, "new content").unwrap());
    assert!(backup1.exists());
    assert!(files_match(&source_file, &dest_file));

    // -- //
    let backup2 = dest_base.join("mydir/file.txt.~2~");
    assert!(!backup2.exists());

    write(&source_file, "new content 2").unwrap();
    assert!(file_contains(&source_file, "new content 2").unwrap());

    out = run(&[
        "--driver", drv,
        "-r",
        "--backup=auto",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_file, "new content 2").unwrap());
    assert!(backup1.exists());
    assert!(backup2.exists());
    assert!(files_match(&source_file, &dest_file));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn dir_copy_deref_symlinks(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    let source_file = source_path.join("file.txt");
    let source_rlink = source_path.join("link.txt");
    create_dir_all(&source_path).unwrap();
    create_file(&source_file, "orig").unwrap();
    symlink("file.txt", source_rlink).unwrap();
    symlink("/etc/hosts", source_path.join("hosts")).unwrap();

    let dest_base = dir.path().join("dest");
    let dest_file = dest_base.join("file.txt");
    let dest_rlink = dest_base.join("link.txt");

    let out = run(&[
        "--driver", drv,
        "--recursive",
        "--dereference",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ])
    .unwrap();

    assert!(out.status.success());
    assert!(dest_file.exists());
    assert!(! dest_rlink
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(! dest_base
        .join("hosts")
        .symlink_metadata()
        .unwrap()
        .file_type()
        .is_symlink());
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn test_nested_symlinks(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();

    let file = source_path.join("link-0.txt");
    create_file(&file, "data").unwrap();

    for i in 1..10 {
        let from = source_path.join(format!("link-{}.txt", i-1));
        let to = source_path.join(format!("link-{i}.txt"));
        symlink(from, to).unwrap();
    }

    let dest_base = dir.path().join("dest");

    let out = run(&[
        "--driver", drv,
        "--recursive",
        "--dereference",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());

    for i in 1..10 {
        let dest_link = dest_base.join(format!("link-{i}.txt"));
        assert!(dest_link.exists());
        assert!(!dest_link.is_symlink());
        assert!(dest_link.is_file());
        assert!(file_contains(&dest_link, "data").unwrap());
    }
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn test_deep_symlinks(drv: &str) {
    let dir = tempdir_rel().unwrap();

    let source_path = dir.path().join("mydir");
    create_dir_all(&source_path).unwrap();

    let file = source_path.join("link-0.txt");
    create_file(&file, "data").unwrap();

    for i in 1..100 {
        let from = source_path.join(format!("link-{}.txt", i-1));
        let to = source_path.join(format!("link-{i}.txt"));
        symlink(from, to).unwrap();
    }

    let dest_base = dir.path().join("dest");

    let out = run(&[
        "--driver", drv,
        "--recursive",
        "--dereference",
        source_path.to_str().unwrap(),
        dest_base.to_str().unwrap(),
    ]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Too many levels of symbolic links"));
}

#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
#[cfg_attr(not(feature = "test_run_root"), ignore = "Not root, skipping")]
fn file_copy_ownership(drv: &str) {
    if rustix::process::geteuid() != rustix::process::Uid::ROOT {
        panic!("Process is not root");
    }
    let dir = tempdir_rel().unwrap();
    let source_dir = dir.path().join("srcdir");
    let src_int_dir = source_dir.join("inter");
    create_dir_all(&src_int_dir).unwrap();
    let source_file = src_int_dir.join("source.txt");
    let text = "This is a test file.";
    create_file(&source_file, text).unwrap();


    let dest_dir = dir.path().join("dstdir");
    let dest_int_dir = dest_dir.join("inter");
    let dest_file = dest_int_dir.join("source.txt");

    let id = Some(1);
    chown(&source_dir, id, id).unwrap();
    chown(&src_int_dir, id, id).unwrap();
    chown(&source_file, id, id).unwrap();

    assert_eq!(1, source_dir.metadata().unwrap().uid());
    assert_eq!(1, source_dir.metadata().unwrap().gid());
    assert_eq!(1, src_int_dir.metadata().unwrap().uid());
    assert_eq!(1, src_int_dir.metadata().unwrap().gid());
    assert_eq!(1, source_file.metadata().unwrap().uid());
    assert_eq!(1, source_file.metadata().unwrap().gid());

    let out = run(&[
        "--driver", drv,
        "--ownership",
        "--recursive",
        source_dir.to_str().unwrap(),
        dest_dir.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dest_file, text).unwrap());

    assert_eq!(1, dest_dir.metadata().unwrap().uid());
    assert_eq!(1, dest_dir.metadata().unwrap().gid());
    assert_eq!(1, dest_int_dir.metadata().unwrap().uid());
    assert_eq!(1, dest_int_dir.metadata().unwrap().gid());
    assert_eq!(1, dest_file.metadata().unwrap().uid());
    assert_eq!(1, dest_file.metadata().unwrap().gid());
}

// ===== --sync tests =====

#[test]
fn sync_source_must_be_dir() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("file.txt");
    let dst = dir.path().join("dst");
    create_file(&src, "content").unwrap();
    create_dir_all(&dst).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("source must be a directory"));
}

#[test]
fn sync_dest_must_not_be_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst.txt");
    create_dir_all(&src).unwrap();
    create_file(&dst, "x").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("destination must be a directory"));
}

#[test]
fn sync_requires_single_source() {
    let dir = tempdir_rel().unwrap();
    let src1 = dir.path().join("src1");
    let src2 = dir.path().join("src2");
    let dst  = dir.path().join("dst");
    create_dir_all(&src1).unwrap();
    create_dir_all(&src2).unwrap();
    create_dir_all(&dst).unwrap();

    let out = run(&[
        "--sync",
        src1.to_str().unwrap(),
        src2.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("exactly one source"));
}

#[test]
fn sync_same_source_and_dest() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    create_dir_all(&src).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), src.to_str().unwrap()]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("same as destination"));
}

#[test]
fn sync_incompatible_with_no_clobber() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();

    let out = run(&[
        "--sync", "--no-clobber",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--sync and --no-clobber"));
}

#[test]
fn sync_creates_new_dest() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst"); // does not exist yet
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "hello").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst.join("a.txt"), "hello").unwrap());
}

#[test]
fn sync_copies_tree() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(src.join("sub")).unwrap();
    create_file(&src.join("a.txt"), "aaa").unwrap();
    create_file(&src.join("sub/b.txt"), "bbb").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst.join("a.txt"), "aaa").unwrap());
    assert!(file_contains(&dst.join("sub/b.txt"), "bbb").unwrap());
}

#[test]
fn sync_deletes_stale_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&src.join("keep.txt"), "keep").unwrap();
    create_file(&dst.join("stale.txt"), "stale").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(dst.join("keep.txt").exists());
    assert!(!dst.join("stale.txt").exists());
}

#[test]
fn sync_deletes_stale_dir() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    // dst has a directory tree not present in src
    create_dir_all(dst.join("stale/sub")).unwrap();
    create_file(&dst.join("stale/file.txt"), "x").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(!dst.join("stale").exists());
}

#[test]
fn sync_copies_new_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "aaa").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    // Add a new file to source and sync again.
    create_file(&src.join("b.txt"), "bbb").unwrap();
    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst.join("a.txt"), "aaa").unwrap());
    assert!(file_contains(&dst.join("b.txt"), "bbb").unwrap());
}

#[test]
fn sync_updates_changed_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst.join("f.txt"), "v1").unwrap());

    // Write different-size content so a size mismatch is guaranteed regardless
    // of filesystem mtime granularity.
    write(src.join("f.txt"), "v2_updated_content").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst.join("f.txt"), "v2_updated_content").unwrap());
}

#[test]
fn sync_skips_unchanged_file() {
    // Files where src mtime + size match dst must not be re-copied.
    // Verify this by corrupting the dst content (keeping size and mtime
    // identical to src) then asserting that a subsequent sync leaves the
    // corrupted content in place.
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    // Both strings are 2 bytes so size stays the same after we swap content.
    create_file(&src.join("f.txt"), "v1").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let dst_file = dst.join("f.txt");

    // Record dst mtime (equals src mtime after the first sync).
    let saved_mtime = dst_file.metadata().unwrap().modified().unwrap();

    // Overwrite dst content with same-size "v2", then restore the mtime so
    // that xcp sees matching mtime + size and skips the file.
    write(&dst_file, "v2").unwrap();
    let ft = FileTimes::new().set_modified(saved_mtime);
    File::open(&dst_file).unwrap().set_times(ft).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    // dst must still hold "v2" — proving the file was not re-copied.
    assert!(file_contains(&dst_file, "v2").unwrap());
}

#[test]
fn sync_dir_replaces_file_in_dest() {
    // Source has a directory where dest has a plain file with the same name.
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(src.join("foo")).unwrap();
    create_file(&src.join("foo/bar.txt"), "content").unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&dst.join("foo"), "i am a file").unwrap(); // file where a dir is expected

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(dst.join("foo").is_dir());
    assert!(file_contains(&dst.join("foo/bar.txt"), "content").unwrap());
}

#[test]
fn sync_file_replaces_dir_in_dest() {
    // Source has a plain file where dest has a directory with the same name.
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("foo"), "i am a file").unwrap();
    create_dir_all(dst.join("foo")).unwrap();
    create_file(&dst.join("foo/bar.txt"), "stale").unwrap(); // dir where a file is expected

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(dst.join("foo").is_file());
    assert!(file_contains(&dst.join("foo"), "i am a file").unwrap());
}

#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_overwrites_readonly_file() {
    // A read-only file in dest that differs from source must be
    // overwritten, and the final permissions must match the source.
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();

    create_file(&src.join("ro.txt"), "new content").unwrap();
    set_permissions(src.join("ro.txt"), Permissions::from_mode(0o444)).unwrap();

    // Place a read-only file in dst with different (shorter) content so
    // sync detects a size mismatch and tries to overwrite it.
    create_file(&dst.join("ro.txt"), "old").unwrap();
    set_permissions(dst.join("ro.txt"), Permissions::from_mode(0o444)).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst.join("ro.txt"), "new content").unwrap());
    // Permissions must be copied from source: still 0444.
    let mode = dst.join("ro.txt").metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o444);
}

#[test]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn sync_creates_symlink() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("target.txt"), "data").unwrap();
    symlink("target.txt", src.join("link.txt")).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    let link_meta = dst.join("link.txt").symlink_metadata().unwrap();
    assert!(link_meta.file_type().is_symlink());
    assert_eq!(
        dst.join("link.txt").read_link().unwrap(),
        std::path::Path::new("target.txt")
    );
}

#[test]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn sync_updates_changed_symlink() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "a").unwrap();
    create_file(&src.join("b.txt"), "b").unwrap();
    symlink("a.txt", src.join("link.txt")).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert_eq!(
        dst.join("link.txt").read_link().unwrap(),
        std::path::Path::new("a.txt")
    );

    // Change the symlink target in source.
    remove_file(src.join("link.txt")).unwrap();
    symlink("b.txt", src.join("link.txt")).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert_eq!(
        dst.join("link.txt").read_link().unwrap(),
        std::path::Path::new("b.txt")
    );
}

// ===== directory metadata sync tests =====

#[test]
fn sync_copies_dir_timestamps() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(src.join("sub")).unwrap();
    create_file(&src.join("sub/f.txt"), "data").unwrap();

    // Set a well-known mtime in the past on the source subdirectory.
    set_time_past(&src.join("sub")).unwrap();
    let expected_mtime = src.join("sub").metadata().unwrap().modified().unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    let got_mtime = dst.join("sub").metadata().unwrap().modified().unwrap();
    assert!(
        timestamps_same(&expected_mtime, &got_mtime),
        "dest directory mtime must match source"
    );
}

#[test]
fn sync_no_timestamps_leaves_dir_mtime_unchanged() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(src.join("sub")).unwrap();
    create_file(&src.join("sub/f.txt"), "data").unwrap();

    set_time_past(&src.join("sub")).unwrap();

    let out = run(&[
        "--sync", "--no-timestamps",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    let src_mtime = src.join("sub").metadata().unwrap().modified().unwrap();
    let dst_mtime = dst.join("sub").metadata().unwrap().modified().unwrap();
    assert!(
        !timestamps_same(&src_mtime, &dst_mtime),
        "dest directory mtime must not be copied when --no-timestamps is set"
    );
}

// ===== --hardlinks tests =====

#[test]
fn sync_preserves_hardlinks() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    create_file(&src.join("file1.txt"), "shared content").unwrap();
    fs::hard_link(src.join("file1.txt"), src.join("file2.txt")).unwrap();

    let m = src.join("file1.txt").symlink_metadata().unwrap();
    assert_eq!(m.nlink(), 2);

    let out = run(&[
        "--sync", "--hardlinks",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    let m1 = dst.join("file1.txt").symlink_metadata().unwrap();
    let m2 = dst.join("file2.txt").symlink_metadata().unwrap();
    assert_eq!(m1.ino(), m2.ino(), "file1 and file2 must share an inode");
    assert_eq!(m1.dev(), m2.dev());
}

#[test]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn sync_hardlinks_replaces_symlink_in_dest() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();

    create_file(&src.join("file1.txt"), "content").unwrap();
    fs::hard_link(src.join("file1.txt"), src.join("file2.txt")).unwrap();

    // Pre-existing dest: file1 is a regular file, file2 is a symlink.
    create_file(&dst.join("file1.txt"), "content").unwrap();
    symlink("file1.txt", dst.join("file2.txt")).unwrap();

    let out = run(&[
        "--sync", "--hardlinks",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    let m1 = dst.join("file1.txt").symlink_metadata().unwrap();
    let m2 = dst.join("file2.txt").symlink_metadata().unwrap();
    assert!(!m2.file_type().is_symlink(), "file2 must be a regular file, not a symlink");
    assert_eq!(m1.ino(), m2.ino(), "file1 and file2 must share an inode");
}

#[test]
fn sync_hardlinks_replaces_dir_in_dest() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();

    create_file(&src.join("file1.txt"), "content").unwrap();
    fs::hard_link(src.join("file1.txt"), src.join("file2.txt")).unwrap();

    // Pre-existing dest: file1 is a regular file, file2 is a directory.
    create_file(&dst.join("file1.txt"), "content").unwrap();
    create_dir_all(dst.join("file2.txt")).unwrap();

    let out = run(&[
        "--sync", "--hardlinks",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    let m1 = dst.join("file1.txt").symlink_metadata().unwrap();
    let m2 = dst.join("file2.txt").symlink_metadata().unwrap();
    assert!(m2.file_type().is_file(), "file2 must be a regular file, not a directory");
    assert_eq!(m1.ino(), m2.ino(), "file1 and file2 must share an inode");
}

#[test]
fn sync_hardlinks_requires_sync_flag() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("file.txt");
    let dst = dir.path().join("dst.txt");
    create_file(&src, "x").unwrap();

    let out = run(&["--hardlinks", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--hardlinks requires --sync"));
}

// ===== --special tests =====

#[test]
#[cfg_attr(feature = "test_no_sockets", ignore = "No FS support")]
fn sync_special_skipped_by_default() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    let _sock = UnixListener::bind(src.join("sock.s")).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(!dst.join("sock.s").exists(), "socket must be skipped without --special");
}

#[test]
#[cfg_attr(feature = "test_no_sockets", ignore = "No FS support")]
fn sync_special_copies_socket_with_flag() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    let _sock = UnixListener::bind(src.join("sock.s")).unwrap();

    let out = run(&[
        "--sync", "--special",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    assert!(dst.join("sock.s").exists(), "socket must be created with --special");
    let ft = dst.join("sock.s").symlink_metadata().unwrap().file_type();
    assert!(!ft.is_file() && !ft.is_dir() && !ft.is_symlink());
}

// ===== --xattrs tests =====

#[test]
#[cfg_attr(feature = "test_no_xattr", ignore = "No FS support")]
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn sync_xattrs_syncs_unchanged_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();

    // Initial sync: copies file and its (empty) xattrs.
    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    // Set xattr on source, keep mtime/size unchanged so the file looks identical.
    xattr::set(src.join("f.txt"), "user.sync_test", b"value1").unwrap();
    let saved = dst.join("f.txt").metadata().unwrap().modified().unwrap();
    // Touch src mtime back to match dst so needs_copy returns false.
    let ft = FileTimes::new().set_modified(saved);
    File::open(src.join("f.txt")).unwrap().set_times(ft).unwrap();

    // Sync without --xattrs: xattr NOT propagated (file skipped).
    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert_eq!(
        xattr::get(dst.join("f.txt"), "user.sync_test").unwrap(),
        None,
        "xattr must not be copied without --xattrs"
    );

    // Sync with --xattrs: xattr propagated even though file is "unchanged".
    let out = run(&[
        "--sync", "--xattrs",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    assert_eq!(
        xattr::get(dst.join("f.txt"), "user.sync_test").unwrap().unwrap(),
        b"value1",
        "xattr must be synced with --xattrs"
    );
}

// ===== --sync-full tests =====

#[test]
fn sync_full_implies_sync() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "hello").unwrap();

    // --sync-full without explicit --sync must still work.
    let out = run(&["--sync-full", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst.join("a.txt"), "hello").unwrap());
}

#[test]
fn sync_full_enables_hardlinks() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    create_file(&src.join("file1.txt"), "shared").unwrap();
    fs::hard_link(src.join("file1.txt"), src.join("file2.txt")).unwrap();

    let out = run(&["--sync-full", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    let m1 = dst.join("file1.txt").symlink_metadata().unwrap();
    let m2 = dst.join("file2.txt").symlink_metadata().unwrap();
    assert_eq!(m1.ino(), m2.ino(), "--sync-full must preserve hard links");
}

#[test]
fn sync_dry_run_does_not_modify_dest() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(src.join("sub")).unwrap();
    create_file(&src.join("a.txt"), "new").unwrap();
    create_file(&src.join("sub/b.txt"), "new").unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&dst.join("stale.txt"), "stale").unwrap();

    let out = run(&["--sync", "--dry-run", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    // Dry-run must not create new files.
    assert!(!dst.join("a.txt").exists());
    assert!(!dst.join("sub").exists());
    // Dry-run must not delete stale files.
    assert!(dst.join("stale.txt").exists());
}

#[test]
fn sync_dry_run_reports_actions() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "hello").unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&dst.join("stale.txt"), "stale").unwrap();

    let out = run(&["--sync", "--dry-run", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("would copy"), "expected 'would copy' in: {stdout}");
    assert!(stdout.contains("would delete"), "expected 'would delete' in: {stdout}");
}

#[test]
fn sync_dry_run_requires_sync() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "hello").unwrap();

    let out = run(&["--dry-run", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--dry-run requires --sync"));
}

#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_updates_file_perms_without_recopy() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();
    set_permissions(src.join("f.txt"), Permissions::from_mode(0o644)).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    // Replace dst payload with same-size sentinel while preserving mtime, then
    // change only src permissions. Sync must update dst mode without re-copying.
    let dst_file = dst.join("f.txt");
    let saved_mtime = dst_file.metadata().unwrap().modified().unwrap();
    write(&dst_file, "v2").unwrap();
    File::open(&dst_file)
        .unwrap()
        .set_times(FileTimes::new().set_modified(saved_mtime))
        .unwrap();
    set_permissions(src.join("f.txt"), Permissions::from_mode(0o750)).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert_eq!(dst_file.metadata().unwrap().permissions().mode() & 0o777, 0o750);
    assert!(file_contains(&dst_file, "v2").unwrap());
}

#[test]
fn sync_updates_file_atime_without_recopy() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let dst_file = dst.join("f.txt");
    let src_meta = src.join("f.txt").metadata().unwrap();
    let saved_mtime = src_meta.modified().unwrap();
    let past_atime = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(60 * 60 * 24 * 365))
        .unwrap();

    // Mutate dst content keeping size + mtime equal to src.
    write(&dst_file, "v2").unwrap();
    File::open(&dst_file)
        .unwrap()
        .set_times(FileTimes::new().set_modified(saved_mtime))
        .unwrap();

    // Update only src atime (mtime remains identical).
    File::open(src.join("f.txt"))
        .unwrap()
        .set_times(FileTimes::new().set_accessed(past_atime).set_modified(saved_mtime))
        .unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let src_atime = src.join("f.txt").metadata().unwrap().accessed().unwrap();
    let dst_atime = dst_file.metadata().unwrap().accessed().unwrap();
    assert!(timestamps_same(&src_atime, &dst_atime));
    assert!(file_contains(&dst_file, "v2").unwrap());
}

#[test]
#[cfg_attr(feature = "test_no_xattr", ignore = "No FS support")]
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn sync_flag_change_xattrs_no_recopy() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let dst_file = dst.join("f.txt");
    let saved_mtime = dst_file.metadata().unwrap().modified().unwrap();
    write(&dst_file, "v2").unwrap();
    File::open(&dst_file)
        .unwrap()
        .set_times(FileTimes::new().set_modified(saved_mtime))
        .unwrap();

    xattr::set(src.join("f.txt"), "user.flag_test", b"val").unwrap();
    File::open(src.join("f.txt"))
        .unwrap()
        .set_times(FileTimes::new().set_modified(saved_mtime))
        .unwrap();

    let out = run(&[
        "--sync", "--xattrs",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    assert_eq!(
        xattr::get(&dst_file, "user.flag_test").unwrap().unwrap(),
        b"val"
    );
    assert!(file_contains(&dst_file, "v2").unwrap());
}

#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_readonly_dir_create_and_update() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    let ro = src.join("ro_dir");
    create_dir_all(ro.join("sub")).unwrap();
    create_file(&ro.join("sub/f.txt"), "v1").unwrap();
    create_file(&ro.join("stale.txt"), "stale").unwrap();
    set_permissions(&ro, Permissions::from_mode(0o555)).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert_eq!(dst.join("ro_dir").metadata().unwrap().permissions().mode() & 0o777, 0o555);
    assert!(file_contains(&dst.join("ro_dir/sub/f.txt"), "v1").unwrap());

    // Modify source inside ro_dir, then lock it back down to 0555.
    set_permissions(&ro, Permissions::from_mode(0o755)).unwrap();
    write(ro.join("sub/f.txt"), "v2_longer").unwrap();
    create_file(&ro.join("new.txt"), "new").unwrap();
    remove_file(ro.join("stale.txt")).unwrap();
    set_permissions(&ro, Permissions::from_mode(0o555)).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst.join("ro_dir/sub/f.txt"), "v2_longer").unwrap());
    assert!(file_contains(&dst.join("ro_dir/new.txt"), "new").unwrap());
    assert!(!dst.join("ro_dir/stale.txt").exists());
    assert_eq!(dst.join("ro_dir").metadata().unwrap().permissions().mode() & 0o777, 0o555);

    set_permissions(&ro, Permissions::from_mode(0o755)).unwrap();
    set_permissions(dst.join("ro_dir"), Permissions::from_mode(0o755)).unwrap();
}

#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_unreadable_dest_dir_perms_and_timestamps() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(src.join("sub")).unwrap();
    create_dir_all(src.join("no_write")).unwrap();
    set_time_past(&src.join("sub")).unwrap();
    set_time_past(&src.join("no_write")).unwrap();
    set_permissions(src.join("sub"), Permissions::from_mode(0o755)).unwrap();
    set_permissions(src.join("no_write"), Permissions::from_mode(0o511)).unwrap();

    create_dir_all(dst.join("sub")).unwrap();
    create_dir_all(dst.join("no_write")).unwrap();
    set_permissions(dst.join("sub"), Permissions::from_mode(0o000)).unwrap();
    set_permissions(dst.join("no_write"), Permissions::from_mode(0o111)).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    assert_eq!(dst.join("sub").metadata().unwrap().permissions().mode() & 0o777, 0o755);
    assert!(timestamps_same(
        &src.join("sub").metadata().unwrap().modified().unwrap(),
        &dst.join("sub").metadata().unwrap().modified().unwrap(),
    ));
    assert_eq!(dst.join("no_write").metadata().unwrap().permissions().mode() & 0o777, 0o511);
    assert!(timestamps_same(
        &src.join("no_write").metadata().unwrap().modified().unwrap(),
        &dst.join("no_write").metadata().unwrap().modified().unwrap(),
    ));

    set_permissions(src.join("no_write"), Permissions::from_mode(0o755)).unwrap();
    set_permissions(dst.join("no_write"), Permissions::from_mode(0o755)).unwrap();
}

#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_preserves_sgid_with_ownership() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("sgid.bin"), "binary").unwrap();
    set_permissions(src.join("sgid.bin"), Permissions::from_mode(0o2755)).unwrap();

    // Skip if filesystem/mount strips SGID on source itself.
    if src.join("sgid.bin").metadata().unwrap().permissions().mode() & 0o2000 == 0 {
        return;
    }

    let out = run(&[
        "--sync", "--ownership",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    let mode = dst.join("sgid.bin").metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o2755, "SGID bit must be preserved when --ownership is set");
}

#[test]
fn sync_dry_run_never_creates_dest_or_deletes_conflicts() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst_missing = dir.path().join("dst_missing");
    create_dir_all(&src).unwrap();
    create_file(&src.join("dir_conflict"), "file_in_src").unwrap();
    create_file(&src.join("link_conflict"), "file_in_src").unwrap();

    let out = run(&[
        "--sync", "--dry-run",
        src.to_str().unwrap(),
        dst_missing.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    assert!(!dst_missing.exists(), "--dry-run must not create missing dest");

    let dst = dir.path().join("dst");
    create_dir_all(dst.join("dir_conflict")).unwrap();
    create_file(&dst.join("dir_conflict/keep.txt"), "keep").unwrap();
    symlink("target", dst.join("link_conflict")).unwrap();

    let out = run(&[
        "--sync", "--dry-run",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    assert!(dst.join("dir_conflict/keep.txt").exists(), "--dry-run must not delete dir conflict");
    assert!(dst.join("link_conflict").symlink_metadata().unwrap().file_type().is_symlink());
}

#[test]
fn sync_file_replaces_fifo_in_dest() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&src.join("item"), "regular").unwrap();

    let status = std::process::Command::new("mkfifo")
        .arg(dst.join("item"))
        .status()
        .unwrap();
    assert!(status.success());

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(dst.join("item").symlink_metadata().unwrap().file_type().is_file());
    assert!(file_contains(&dst.join("item"), "regular").unwrap());
}

#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_deletes_readonly_stale_dir() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(dst.join("stale_ro")).unwrap();
    create_file(&dst.join("stale_ro/file.txt"), "stale").unwrap();
    set_permissions(dst.join("stale_ro"), Permissions::from_mode(0o555)).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(!dst.join("stale_ro").exists());
}

#[test]
fn sync_overwriting_file_does_not_corrupt_unrelated_hardlink() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();

    create_file(&dst.join("a.txt"), "shared").unwrap();
    fs::hard_link(dst.join("a.txt"), dst.join("b.txt")).unwrap();

    create_file(&src.join("a.txt"), "updated_a").unwrap();
    create_file(&src.join("b.txt"), "shared").unwrap();
    let b_mtime = dst.join("b.txt").metadata().unwrap().modified().unwrap();
    File::open(src.join("b.txt"))
        .unwrap()
        .set_times(FileTimes::new().set_modified(b_mtime))
        .unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst.join("a.txt"), "updated_a").unwrap());
    assert!(file_contains(&dst.join("b.txt"), "shared").unwrap());
}

#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_special_preserves_permissions() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    let status = std::process::Command::new("mkfifo")
        .arg(src.join("pipe"))
        .status()
        .unwrap();
    assert!(status.success());
    set_permissions(src.join("pipe"), Permissions::from_mode(0o666)).unwrap();

    let out = run(&[
        "--sync", "--special",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    let mode = dst.join("pipe").symlink_metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o666);
}

#[test]
fn sync_full_incompatible_with_no_clobber() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();

    let out = run(&[
        "--sync-full", "--no-clobber",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--sync and --no-clobber"));
}

#[test]
fn sync_rejects_dest_inside_source() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = src.join("nested");
    create_dir_all(&src).unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("into itself"));
    assert!(!dst.exists());
}

#[test]
#[cfg_attr(feature = "test_no_symlinks", ignore = "No FS support")]
fn sync_rejects_symlink_source() {
    let dir = tempdir_rel().unwrap();
    let real_src = dir.path().join("real_src");
    let link_src = dir.path().join("link_src");
    let dst = dir.path().join("dst");
    create_dir_all(&real_src).unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&dst.join("keep.txt"), "keep").unwrap();
    symlink(&real_src, &link_src).unwrap();

    let out = run(&["--sync", link_src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("source must be a directory"));
    assert!(dst.join("keep.txt").exists());
}

#[test]
#[cfg(feature = "parblock")]
fn sync_works_with_parblock_driver() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(src.join("sub")).unwrap();
    create_file(&src.join("a.txt"), "aaa").unwrap();
    create_file(&src.join("sub/b.txt"), "bbb").unwrap();
    set_time_past(&src.join("sub")).unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&dst.join("stale.txt"), "stale").unwrap();

    let out = run(&[
        "--driver", "parblock", "--sync",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst.join("a.txt"), "aaa").unwrap());
    assert!(file_contains(&dst.join("sub/b.txt"), "bbb").unwrap());
    assert!(!dst.join("stale.txt").exists());
    assert!(timestamps_same(
        &src.join("sub").metadata().unwrap().modified().unwrap(),
        &dst.join("sub").metadata().unwrap().modified().unwrap(),
    ));
}

#[test]
#[cfg_attr(feature = "test_no_xattr", ignore = "No FS support")]
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn sync_xattrs_removes_stale_xattr_on_recopy() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_dir_all(&dst).unwrap();
    create_file(&src.join("f.txt"), "updated_payload").unwrap();
    create_file(&dst.join("f.txt"), "old").unwrap();
    xattr::set(dst.join("f.txt"), "user.stale", b"old_val").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst.join("f.txt"), "updated_payload").unwrap());
    assert_eq!(xattr::get(dst.join("f.txt"), "user.stale").unwrap(), None);
}

#[test]
#[cfg_attr(not(feature = "test_run_root"), ignore = "Not root, skipping")]
fn sync_strips_suid_without_ownership_and_preserves_with_ownership() {
    if rustix::process::geteuid() != rustix::process::Uid::ROOT {
        panic!("Process is not root");
    }
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst_no_own = dir.path().join("dst_no_own");
    let dst_own = dir.path().join("dst_own");
    create_dir_all(&src).unwrap();

    let src_file = src.join("suid.bin");
    create_file(&src_file, "binary").unwrap();
    // Apply chown before chmod so the kernel does not strip SUID on src itself.
    chown(&src_file, Some(1), Some(1)).unwrap();
    set_permissions(&src_file, Permissions::from_mode(0o4755)).unwrap();

    // Sync with --no-ownership: dst file is owned by root (0:0), so SUID must be stripped.
    let out = run(&[
        "--sync", "--no-ownership",
        src.to_str().unwrap(),
        dst_no_own.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    let m_no_own = dst_no_own.join("suid.bin").metadata().unwrap();
    assert_eq!(m_no_own.uid(), 0);
    assert_eq!(m_no_own.gid(), 0);
    assert_eq!(m_no_own.permissions().mode() & 0o7777, 0o0755);

    // Plain --sync enables ownership by default: dst file keeps uid/gid 1:1, so SUID is preserved.
    chown(&src, Some(1), Some(1)).unwrap();
    let out = run(&[
        "--sync",
        src.to_str().unwrap(),
        dst_own.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    let m_own = dst_own.join("suid.bin").metadata().unwrap();
    assert_eq!(m_own.uid(), 1);
    assert_eq!(m_own.gid(), 1);
    assert_eq!(m_own.permissions().mode() & 0o7777, 0o4755);

    // Incremental --sync as root on an already-synced directory: modified and
    // newly created files must also preserve uid/gid 1:1 rather than becoming 0:0.
    write(&src_file, "updated binary payload").unwrap();
    chown(&src_file, Some(1), Some(1)).unwrap();
    set_permissions(&src_file, Permissions::from_mode(0o4755)).unwrap();
    let new_file = src.join("added.txt");
    create_file(&new_file, "added").unwrap();
    chown(&new_file, Some(1), Some(1)).unwrap();
    chown(&src, Some(1), Some(1)).unwrap();

    let out = run(&[
        "--sync",
        src.to_str().unwrap(),
        dst_own.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    let m_updated = dst_own.join("suid.bin").metadata().unwrap();
    assert_eq!(m_updated.uid(), 1);
    assert_eq!(m_updated.gid(), 1);
    assert_eq!(m_updated.permissions().mode() & 0o7777, 0o4755);
    let m_added = dst_own.join("added.txt").metadata().unwrap();
    assert_eq!(m_added.uid(), 1);
    assert_eq!(m_added.gid(), 1);
    let m_dir = dst_own.metadata().unwrap();
    assert_eq!(m_dir.uid(), 1);
    assert_eq!(m_dir.gid(), 1);
}

// ===== --checksum tests =====

#[test]
fn checksum_requires_sync() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "data").unwrap();

    let out = run(&["--checksum", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--checksum requires --sync"));
}

/// When mtime+size match but content differs, --checksum must trigger a re-copy.
#[test]
fn sync_checksum_detects_tampered_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let src_file = src.join("f.txt");
    let dst_file = dst.join("f.txt");
    let saved_mtime = src_file.metadata().unwrap().modified().unwrap();

    // Replace dst content with same-size data, then restore mtime to match src.
    write(&dst_file, "v2").unwrap();
    let ft = FileTimes::new().set_modified(saved_mtime);
    File::open(&dst_file).unwrap().set_times(ft).unwrap();

    // Without --checksum the tampered dst is not detected.
    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst_file, "v2").unwrap(), "file must not have been re-copied without --checksum");

    // With --checksum the content difference is detected and dst is corrected.
    let out = run(&["--sync", "--checksum", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst_file, "v1").unwrap(), "file must have been re-copied with --checksum");
}

/// When content is actually identical, --checksum must not trigger a re-copy.
#[test]
fn sync_checksum_skips_identical_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "hello").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let dst_file = dst.join("f.txt");
    // If the file is re-copied, File::create() produces a new inode.
    let inode_before = dst_file.metadata().unwrap().ino();

    let out = run(&["--sync", "--checksum", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let inode_after = dst_file.metadata().unwrap().ino();
    assert_eq!(inode_before, inode_after, "inode must not change: file should have been skipped");
    assert!(file_contains(&dst_file, "hello").unwrap());
}

/// --dry-run + --checksum must report "would copy (checksum differs)" without touching files.
#[test]
fn sync_checksum_dry_run_reports_differences() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let src_file = src.join("f.txt");
    let dst_file = dst.join("f.txt");
    let saved_mtime = src_file.metadata().unwrap().modified().unwrap();

    write(&dst_file, "v2").unwrap();
    let ft = FileTimes::new().set_modified(saved_mtime);
    File::open(&dst_file).unwrap().set_times(ft).unwrap();

    let out = run(&[
        "--sync", "--checksum", "--dry-run",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("would copy (checksum differs)"),
        "expected 'would copy (checksum differs)' in: {stdout}"
    );
    // Dry-run must not have modified the destination.
    assert!(file_contains(&dst_file, "v2").unwrap(), "dry-run must not modify destination");
}

/// --dry-run + --checksum must NOT report a difference when content is identical.
#[test]
fn sync_checksum_dry_run_silent_when_identical() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "same").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let out = run(&[
        "--sync", "--checksum", "--dry-run",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        !stdout.contains("would copy"),
        "must not report a copy for an identical file; got: {stdout}"
    );
}

/// --checksum-workers N must be accepted and produce correct results.
#[test]
fn sync_checksum_workers_option() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "v1").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let src_file = src.join("f.txt");
    let dst_file = dst.join("f.txt");
    let saved_mtime = src_file.metadata().unwrap().modified().unwrap();

    write(&dst_file, "v2").unwrap();
    let ft = FileTimes::new().set_modified(saved_mtime);
    File::open(&dst_file).unwrap().set_times(ft).unwrap();

    let out = run(&[
        "--sync", "--checksum", "--checksum-workers", "2",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst_file, "v1").unwrap(), "file must have been re-copied");
}

/// With multiple files, only those with differing content must be re-copied.
#[test]
fn sync_checksum_partial_mismatch() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("same.txt"), "hello").unwrap();
    create_file(&src.join("diff.txt"), "v1x").unwrap(); // 3 bytes

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    // Tamper diff.txt in dst with same-size content, keep mtime to fool metadata check.
    let saved_mtime = src.join("diff.txt").metadata().unwrap().modified().unwrap();
    write(dst.join("diff.txt"), "v2x").unwrap();
    let ft = FileTimes::new().set_modified(saved_mtime);
    File::open(dst.join("diff.txt")).unwrap().set_times(ft).unwrap();

    // same.txt is genuinely unchanged; record its inode.
    let inode_same_before = dst.join("same.txt").metadata().unwrap().ino();

    let out = run(&["--sync", "--checksum", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    // same.txt must not have been re-copied.
    let inode_same_after = dst.join("same.txt").metadata().unwrap().ino();
    assert_eq!(inode_same_before, inode_same_after, "same.txt must not have been re-copied");

    // diff.txt must have been corrected.
    assert!(file_contains(&dst.join("diff.txt"), "v1x").unwrap(), "diff.txt must be corrected");
}

/// --checksum + --hardlinks: a hard-linked file whose content was tampered must be re-copied.
#[test]
fn sync_checksum_detects_tampered_hardlinked_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("file1.txt"), "v1").unwrap();
    fs::hard_link(src.join("file1.txt"), src.join("file2.txt")).unwrap();

    let out = run(&["--sync", "--hardlinks", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let dst_file1 = dst.join("file1.txt");
    let saved_mtime = dst_file1.metadata().unwrap().modified().unwrap();

    // Corrupt file1.txt in dst with same-size content.
    write(&dst_file1, "v2").unwrap();
    let ft = FileTimes::new().set_modified(saved_mtime);
    File::open(&dst_file1).unwrap().set_times(ft).unwrap();

    let out = run(&[
        "--sync", "--checksum", "--hardlinks",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();

    assert!(out.status.success());
    assert!(file_contains(&dst_file1, "v1").unwrap(), "hard-linked file must have been re-copied");
    assert_eq!(
        dst_file1.metadata().unwrap().ino(),
        dst.join("file2.txt").metadata().unwrap().ino(),
        "hard-linked files must remain linked after checksum re-copy"
    );
}

/// --sync must refuse when source is nested inside destination (otherwise delete_stale would wipe source).
#[test]
fn sync_rejects_source_inside_dest() {
    let dir = tempdir_rel().unwrap();
    let parent = dir.path().join("parent");
    let src = parent.join("src");
    create_dir_all(&src).unwrap();
    create_file(&src.join("keep.txt"), "precious").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), parent.to_str().unwrap()]).unwrap();
    assert!(!out.status.success(), "--sync must reject source inside destination");
    assert!(
        file_contains(&src.join("keep.txt"), "precious").unwrap(),
        "source directory must not be deleted"
    );
}

/// --sync and --sync-full must reject --backup != none.
#[test]
fn sync_incompatible_with_backup() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    let out = run(&[
        "--sync", "--backup=numbered",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(!out.status.success(), "--sync with --backup=numbered must fail");

    let out = run(&[
        "--sync-full", "--backup=auto",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(!out.status.success(), "--sync-full with --backup=auto must fail");
}

/// --checksum-workers without --checksum must fail.
#[test]
fn sync_checksum_workers_requires_checksum() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    let out = run(&[
        "--sync", "--checksum-workers", "2",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(!out.status.success(), "--checksum-workers without --checksum must fail");
}

/// --sync --checksum --hardlinks --dry-run must report both checksum mismatch and hard-link relink.
#[test]
fn sync_checksum_hardlinks_dry_run_reports_checksum_and_hardlink() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "v1").unwrap();
    fs::hard_link(src.join("a.txt"), src.join("b.txt")).unwrap();

    let out = run(&["--sync", "--hardlinks", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let dst_a = dst.join("a.txt");
    let saved_mtime = dst_a.metadata().unwrap().modified().unwrap();
    write(&dst_a, "v2").unwrap();
    let ft = FileTimes::new().set_modified(saved_mtime);
    File::open(&dst_a).unwrap().set_times(ft).unwrap();

    let out = run(&[
        "--sync", "--checksum", "--hardlinks", "--dry-run",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("would copy (checksum differs):"),
        "expected checksum notice in stdout, got: {stdout}"
    );
    assert!(
        stdout.contains("would hard link:"),
        "expected hard link notice in stdout, got: {stdout}"
    );
    // Dry-run must not modify dst.
    assert!(file_contains(&dst_a, "v2").unwrap());
}

/// --sync --hardlinks works with --driver parblock and preserves inodes.
#[test]
#[cfg(feature = "parblock")]
fn sync_hardlinks_works_with_parblock() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("a.txt"), "hello parblock").unwrap();
    fs::hard_link(src.join("a.txt"), src.join("b.txt")).unwrap();

    let out = run(&[
        "--sync", "--hardlinks", "--driver", "parblock",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    assert!(file_contains(&dst.join("a.txt"), "hello parblock").unwrap());
    assert_eq!(
        dst.join("a.txt").metadata().unwrap().ino(),
        dst.join("b.txt").metadata().unwrap().ino(),
        "parblock must preserve hard links in --sync mode"
    );
}

/// --sync --no-perms --xattrs must still copy xattrs on newly copied files.
#[test]
#[cfg_attr(feature = "test_no_xattr", ignore = "No FS support")]
fn sync_no_perms_with_xattrs_copies_xattrs_on_new_file() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    let src_file = src.join("f.txt");
    create_file(&src_file, "xattr-data").unwrap();
    if xattr::set(&src_file, "user.sync_test", b"val42").is_err() {
        return; // filesystem does not support user.* xattrs
    }

    let out = run(&[
        "--sync", "--no-perms", "--xattrs",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());
    assert_eq!(
        xattr::get(dst.join("f.txt"), "user.sync_test").unwrap().as_deref(),
        Some(b"val42".as_slice()),
        "xattrs must be copied on new files when --xattrs is set even with --no-perms"
    );
}

/// Normal (non-sync) copy of a special file over an existing directory must fail
/// and preserve the directory and its contents.
#[test]
fn copy_special_over_dir_fails_without_sync() {
    let dir = tempdir_rel().unwrap();
    let fifo = dir.path().join("myfifo");
    let dst_parent = dir.path().join("dst");
    let conflict_dir = dst_parent.join("myfifo");
    create_dir_all(&conflict_dir).unwrap();
    create_file(&conflict_dir.join("precious.txt"), "keep me").unwrap();

    let status = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(status.success(), "mkfifo failed");

    let out = run(&[fifo.to_str().unwrap(), dst_parent.to_str().unwrap()]).unwrap();
    assert!(!out.status.success(), "copying a FIFO over a directory without --sync must fail");
    assert!(
        file_contains(&conflict_dir.join("precious.txt"), "keep me").unwrap(),
        "existing directory contents must not be deleted"
    );
}

/// --sync --no-perms must restore original modes of read-only directories that
/// were temporarily widened to 0700 during the walk.
#[test]
fn sync_no_perms_restores_widened_readonly_dir() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    let src_ro = src.join("ro");
    let dst_ro = dst.join("ro");
    create_dir_all(&src_ro).unwrap();
    create_dir_all(&dst_ro).unwrap();
    create_file(&src_ro.join("a.txt"), "hello").unwrap();

    fs::set_permissions(&dst_ro, Permissions::from_mode(0o500)).unwrap();

    let out = run(&[
        "--sync", "--no-perms", "--no-timestamps",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    let mode_after = dst_ro.metadata().unwrap().mode() & 0o777;
    // Make writable again so TempDir cleanup succeeds.
    fs::set_permissions(&dst_ro, Permissions::from_mode(0o700)).unwrap();

    assert!(out.status.success());
    assert_eq!(
        mode_after, 0o500,
        "read-only dest dir must be restored to 0500 under --no-perms, not left at 0700"
    );
    assert!(file_contains(&dst_ro.join("a.txt"), "hello").unwrap());
}

/// --sync --checksum (like `rsync -c`): when size and content match but mtime
/// differs, skip data re-copy (inode unchanged) and update mtime in-place.
#[test]
fn sync_checksum_skips_recopy_when_mtime_differs_but_content_matches() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("f.txt"), "identical content").unwrap();

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let dst_file = dst.join("f.txt");
    let inode_before = dst_file.metadata().unwrap().ino();
    let src_mtime = src.join("f.txt").metadata().unwrap().modified().unwrap();

    // Change dst mtime without changing content.
    let older = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    File::open(&dst_file)
        .unwrap()
        .set_times(FileTimes::new().set_modified(older))
        .unwrap();

    let out = run(&["--sync", "--checksum", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());

    let inode_after = dst_file.metadata().unwrap().ino();
    let dst_mtime_after = dst_file.metadata().unwrap().modified().unwrap();
    assert_eq!(
        inode_before, inode_after,
        "--checksum must not re-copy when content is identical despite different mtime"
    );
    assert_eq!(
        dst_mtime_after, src_mtime,
        "--checksum must update mtime in-place when content matches"
    );
}

/// Plain --sync must preserve hard links by default (without passing --hardlinks).
#[cfg_attr(feature = "parblock", test_case("parblock"; "Test with parallel block driver"))]
#[test_case("parfile"; "Test with parallel file driver")]
fn sync_enables_hardlinks_by_default(drv: &str) {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    create_file(&src.join("file1.txt"), "shared content").unwrap();
    fs::hard_link(src.join("file1.txt"), src.join("file2.txt")).unwrap();

    let out = run(&[
        "--driver", drv, "--sync",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());

    let m1 = dst.join("file1.txt").symlink_metadata().unwrap();
    let m2 = dst.join("file2.txt").symlink_metadata().unwrap();
    assert_eq!(m1.ino(), m2.ino(), "plain --sync must preserve hard links by default");
    assert_eq!(m1.dev(), m2.dev());
}

/// --sync --no-hardlinks must copy hard-linked source files as separate inodes.
#[test]
fn sync_no_hardlinks_copies_independently() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    create_file(&src.join("file1.txt"), "shared content").unwrap();
    fs::hard_link(src.join("file1.txt"), src.join("file2.txt")).unwrap();

    let out = run(&[
        "--sync", "--no-hardlinks",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(out.status.success());

    let m1 = dst.join("file1.txt").symlink_metadata().unwrap();
    let m2 = dst.join("file2.txt").symlink_metadata().unwrap();
    assert_ne!(m1.ino(), m2.ino(), "--no-hardlinks must create independent destination inodes");
    assert!(file_contains(&dst.join("file1.txt"), "shared content").unwrap());
    assert!(file_contains(&dst.join("file2.txt"), "shared content").unwrap());
}

/// Plain --sync enables ownership by default, preserving SGID without explicit --ownership.
#[test]
#[cfg_attr(feature = "test_no_perms", ignore = "No FS support")]
fn sync_preserves_sgid_by_default() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();
    create_file(&src.join("sgid.bin"), "binary").unwrap();
    set_permissions(src.join("sgid.bin"), Permissions::from_mode(0o2755)).unwrap();

    if src.join("sgid.bin").metadata().unwrap().permissions().mode() & 0o2000 == 0 {
        return;
    }

    let out = run(&["--sync", src.to_str().unwrap(), dst.to_str().unwrap()]).unwrap();
    assert!(out.status.success());
    let mode = dst.join("sgid.bin").metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o2755, "SGID bit must be preserved by plain --sync");
}

/// Conflicting ownership/hardlink flags and orphan --no-hardlinks must fail validation.
#[test]
fn sync_rejects_conflicting_ownership_and_hardlink_flags() {
    let dir = tempdir_rel().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    create_dir_all(&src).unwrap();

    let out = run(&[
        "--sync", "--ownership", "--no-ownership",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--ownership and --no-ownership"));

    let out = run(&[
        "--sync", "--hardlinks", "--no-hardlinks",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--hardlinks and --no-hardlinks"));

    let out = run(&[
        "-r", "--no-hardlinks",
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
    ]).unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--no-hardlinks requires --sync"));
}
