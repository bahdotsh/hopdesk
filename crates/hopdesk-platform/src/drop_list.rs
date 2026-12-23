//! The list of files on the Windows clipboard, a `DROPFILES`: where the names
//! begin, a point, two flags, and the names with a zero after each and one
//! more at the end.

const HEAD: usize = 20;

pub fn write<'a>(names: impl Iterator<Item = &'a str>) -> Vec<u8> {
    let mut out = vec![0; HEAD];
    out[0] = HEAD as u8;
    out[16] = 1; // the names are UTF-16
    let units = names.flat_map(|name| name.encode_utf16().chain([0])).chain([0]);
    out.extend(units.flat_map(u16::to_le_bytes));
    out
}

/// The names in it, or none when it is not such a list.
pub fn read(raw: &[u8]) -> Vec<String> {
    let number = |at: usize| {
        let bytes = raw.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(bytes) as usize)
    };
    let (Some(start), Some(wide)) = (number(0), number(16)) else { return vec![] };
    let Some(names) = raw.get(start..).filter(|_| wide != 0) else { return vec![] };
    let units: Vec<u16> =
        names.as_chunks::<2>().0.iter().map(|unit| u16::from_le_bytes(*unit)).collect();
    let names = units.split(|unit| *unit == 0).take_while(|name| !name.is_empty());
    names.map(String::from_utf16_lossy).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_reads_as_it_was_written() {
        let names = [r"C:\\Users\\me\\ü.txt", r"D:\\"];
        let mut raw = write(names.into_iter());
        assert_eq!(raw[..4], [20, 0, 0, 0]);
        assert_eq!(raw[raw.len() - 4..], [0; 4]);
        assert_eq!(read(&raw), names);
        raw.extend([7; 9]); // Windows may round the size up
        assert_eq!(read(&raw), names);
        for broken in [&raw[..19], &[0; 20], &[255; 24], &[]] {
            assert!(read(broken).is_empty());
        }
    }
}
