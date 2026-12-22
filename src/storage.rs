//! Durable snapshots for cumulative history. A complete staged snapshot can
//! be recovered after interruption before the atomic replacement.
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub fn load<T: DeserializeOwned + Default>(dir: &Path, name: &str) -> io::Result<T> {
    let read = |extension: &str| -> io::Result<T> {
        let bytes = fs::read(dir.join(format!("{name}.{extension}")))?;
        Ok(serde_json::from_slice(&bytes)?)
    };
    let primary = read("json");
    // A valid staged file was written later than the previous snapshot.
    match read("tmp") {
        Ok(staged) => {
            // Commit the recovered checkpoint before any later save can reuse its temporary path.
            fs::rename(
                dir.join(format!("{name}.tmp")),
                dir.join(format!("{name}.json")),
            )?;
            Ok(staged)
        }
        Err(staged_error) => match primary {
            Ok(value) => Ok(value),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && matches!(
                        staged_error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                    ) =>
            {
                Ok(T::default())
            }
            Err(error) => Err(error),
        },
    }
}

pub fn save<T: Serialize>(dir: &Path, name: &str, value: &T) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let data = serde_json::to_vec(value)?;
    let tmp = dir.join(format!("{name}.tmp"));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, dir.join(format!("{name}.json")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_snapshot_recovers_latest_complete_data() {
        let dir = std::env::temp_dir().join(format!("taske-storage-{}", std::process::id()));
        save(&dir, "test", &vec![1]).unwrap();
        save(&dir, "test", &vec![1, 2]).unwrap();
        assert_eq!(load::<Vec<u32>>(&dir, "test").unwrap(), vec![1, 2]);
        fs::write(dir.join("test.tmp"), b"[1,2,3]").unwrap();
        assert_eq!(load::<Vec<u32>>(&dir, "test").unwrap(), vec![1, 2, 3]);
        fs::write(dir.join("test.tmp"), b"[1,").unwrap();
        assert_eq!(load::<Vec<u32>>(&dir, "test").unwrap(), vec![1, 2, 3]);
        fs::write(dir.join("test.json"), b"invalid").unwrap();
        assert!(load::<Vec<u32>>(&dir, "test").is_err());
        fs::remove_file(dir.join("test.json")).unwrap();
        fs::remove_file(dir.join("test.tmp")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
