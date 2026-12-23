use std::io::Read;

#[binrw::parser(reader)]
pub(crate) fn read(len: u32) -> binrw::BinResult<Vec<u8>> {
	let mut out = Vec::new();
	reader.by_ref().take(len.into()).read_to_end(&mut out)?;
	if out.len() as u64 != u64::from(len) {
		return Err(binrw::Error::Io(std::io::ErrorKind::UnexpectedEof.into()));
	}
	Ok(out)
}
