use std::{
    cell::RefCell,
    fmt::Arguments,
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
};

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

struct Trace {
    writer: BufWriter<File>,
    error: Option<io::Error>,
}

pub fn open(path: &Path) -> io::Result<()> {
    let writer = BufWriter::new(File::create_new(path)?);
    TRACE.with(|trace| {
        *trace.borrow_mut() = Some(Trace {
            writer,
            error: None,
        })
    });
    Ok(())
}

pub fn emit(line: Arguments<'_>) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace
            && trace.error.is_none()
        {
            trace.error = writeln!(trace.writer, "{line}").err();
        }
    });
}

pub fn finish() -> io::Result<()> {
    TRACE.with_borrow_mut(|trace| match trace.take() {
        Some(Trace {
            error: Some(error), ..
        }) => Err(error),
        Some(mut trace) => trace.writer.flush(),
        None => Ok(()),
    })
}
