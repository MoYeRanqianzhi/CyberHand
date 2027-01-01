//! Decode only pictures visible on the lip of the glass. One in-flight
//! read and a fixed number of GPU slots bound the cost of a large drop.
//! The window thread never waits for a file, a decoder or a worker exit.
use crate::{
    input::{Attachment, Kind, Source},
    placement::{Card, MAX_CARDS},
};
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader, Limits, imageops};
use std::{
    fs::{self, File},
    io::{Cursor, Read},
    path::Path,
    rc::Rc,
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

// Twice the displayed size makes the same tile usable at common desktop
// scales. Each visible picture occupies exactly one square in the atlas.
pub const SIDE: u32 = 80;
const MAX_BYTES: u64 = 24 * 1024 * 1024;

#[cfg(windows)]
fn local_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows::{Win32::Storage::FileSystem::GetDriveTypeW, core::PCWSTR};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root contains a complete, nul-terminated drive root.
    // Allow removable, fixed and RAM disks, excluding mapped shares.
    matches!(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }, 2 | 3 | 6)
}

// The centered card and the larger, uncropped view come from one read.
// Keep only the fitted view on the CPU while its file is on screen.
#[derive(Default)]
pub struct Info {
    pub bytes: Option<u64>,
    pub picture: Option<image::RgbaImage>,
    pub dimensions: Option<(u32, u32)>,
}

#[derive(Default)]
struct Decoded {
    info: Info,
    tile: Option<Vec<u8>>,
}

/// Show owns a verified file handle. The name is for local-drive policy
/// only. Never reopen it, even if another process has since replaced it.
pub fn picture(
    path: &Path,
    file: File,
) -> anyhow::Result<cyberhand::agent::interaction::ImagePreview> {
    use anyhow::Context;
    let load = || {
        #[cfg(windows)]
        if !local_drive(path) {
            return None;
        }
        #[cfg(not(windows))]
        let _ = path;
        let meta = file.metadata().ok()?;
        let mut info = Info::default();
        thumbnail(&meta, &mut info, || Some(file))?;
        info.picture
    };
    let picture =
        load().context("Image preview failed. Use a supported image or attach it in files.")?;
    Ok(cyberhand::agent::interaction::ImagePreview {
        width: picture.width(),
        height: picture.height(),
        rgba: picture.into_raw(),
    })
}

fn inspect(path: &Path, kind: Kind) -> Option<Decoded> {
    #[cfg(windows)]
    if !local_drive(path) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut result = Decoded::default();
    result.info.bytes = Some(meta.len());
    if kind == Kind::Photo {
        result.tile = thumbnail(&meta, &mut result.info, || File::open(path).ok());
    }
    Some(result)
}

fn thumbnail(
    meta: &fs::Metadata,
    info: &mut Info,
    open: impl FnOnce() -> Option<File>,
) -> Option<Vec<u8>> {
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        // A cloud provider can turn an innocent-looking read into a
        // download. Leave placeholders and reparse points as icons.
        let skip = FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & skip.0 != 0 {
            return None;
        }
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    open()?.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    decode(bytes, info)
}

fn decode(bytes: impl AsRef<[u8]>, info: &mut Info) -> Option<Vec<u8>> {
    if bytes.as_ref().len() as u64 > MAX_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let side = w.min(h);
    if side == 0
        || u64::from(w) * u64::from(h) > 20_000_000
        || decoder.total_bytes() > 80 * 1024 * 1024
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let image = DynamicImage::from_decoder(decoder).ok()?;
    // The centered square is invariant under EXIF rotations and flips.
    // Apply them to the thumbnail to avoid another full-size allocation.
    let crop = image.view((w - side) / 2, (h - side) / 2, side, side);
    let mut small = DynamicImage::ImageRgba8(imageops::thumbnail(&*crop, SIDE, SIDE));
    small.apply_orientation(orientation);
    let swaps_axes = matches!(
        orientation,
        image::metadata::Orientation::Rotate90
            | image::metadata::Orientation::Rotate270
            | image::metadata::Orientation::Rotate90FlipH
            | image::metadata::Orientation::Rotate270FlipH
    );
    let mut fitted = if swaps_axes {
        image.thumbnail(208, 352)
    } else {
        image.thumbnail(352, 208)
    };
    fitted.apply_orientation(orientation);
    info.picture = Some(fitted.into_rgba8());
    info.dimensions = Some(if swaps_axes { (h, w) } else { (w, h) });
    Some(small.into_bytes())
}

struct Slot {
    id: u64,
    info: Info,
}

#[derive(Default)]
pub struct Thumbnails {
    active: Option<(u64, Receiver<Decoded>)>,
    // The worker alone owns the sender. Even when a hidden window drops
    // its receiver, a new window can wait for that decode to finish
    // without keeping a file, thread handle or result buffer alive.
    worker: Weak<mpsc::Sender<Decoded>>,
    pending: bool,
    // Store failures as well. A corrupt file must not start a decoder
    // on every frame. IDs survive a reorder but never cross submissions.
    slots: [Option<Slot>; MAX_CARDS],
}

impl Thumbnails {
    /// A new surface needs fresh pixels, even if a parked path has the
    /// same attachment ID. Only the one-at-a-time limit spans windows.
    pub fn suspend(&mut self) {
        self.active = None;
        self.slots.fill_with(|| None);
        self.pending = false;
    }

    pub fn info(&self, id: u64) -> Option<&Info> {
        self.slots
            .iter()
            .flatten()
            .find(|s| s.id == id)
            .map(|s| &s.info)
    }

    pub fn refresh(
        &mut self,
        cards: &mut [Card],
        files: &[Rc<Attachment>],
        upload: impl FnOnce(usize, &[u8]),
    ) {
        if !self.pending {
            return;
        }
        if let Some((id, rx)) = &self.active {
            let result = match rx.try_recv() {
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Decoded::default(),
                Ok(result) => result,
            };
            // A removed file cannot write into another card's slot,
            // even when the next draft has the same path.
            if let Some(card) = cards.iter_mut().find(|c| c.id == *id)
                && let Some(slot) = self.slots.iter().position(Option::is_none)
            {
                if let Some(pixels) = result.tile {
                    upload(slot, &pixels);
                    card.photo = Some(slot);
                }
                self.slots[slot] = Some(Slot {
                    id: *id,
                    info: result.info,
                });
            }
            self.active = None;
        }
        // A dropped receiver never blocks a sender. Let its decoder
        // release the full-size image before scheduling another one.
        if self.worker.strong_count() != 0 {
            return;
        }
        self.pending = false;
        for card in cards.iter() {
            if self.info(card.id).is_some() {
                continue;
            }
            let Some(file) = files.iter().find(|f| f.id == card.id) else {
                continue;
            };
            let source = file.source.clone();
            let kind = file.kind;
            let (tx, rx) = mpsc::channel();
            let tx = Arc::new(tx);
            self.worker = Arc::downgrade(&tx);
            if thread::Builder::new()
                .name("thumbnail".into())
                .spawn(move || {
                    let result = match source {
                        Source::File(path) => inspect(&path, kind).unwrap_or_default(),
                        Source::Clipboard(png) => {
                            let mut info = Info {
                                bytes: Some(png.len() as u64),
                                ..Default::default()
                            };
                            let tile = decode(png, &mut info);
                            Decoded { info, tile }
                        }
                        Source::Message(quote) => {
                            // Only the bounded snapshot can supply pixels.
                            // An archived workspace path may now point elsewhere.
                            let mut info = Info::default();
                            let tile = quote.png.as_ref().and_then(|png| decode(png, &mut info));
                            Decoded { info, tile }
                        }
                    };
                    let _ = tx.send(result);
                })
                .is_ok()
            {
                self.pending = true;
                self.active = Some((card.id, rx));
                break;
            }
        }
    }

    // Reconcile on layout changes, not in the render loop. A late read
    // may still finish after removal. It has no card to write to.
    pub fn sync(&mut self, cards: &mut [Card]) {
        self.pending = true;
        for slot in &mut self.slots {
            if slot
                .as_ref()
                .is_some_and(|s| !cards.iter().any(|c| c.id == s.id))
            {
                *slot = None;
            }
        }
        for card in cards {
            card.photo = self.slots.iter().position(|s| {
                s.as_ref()
                    .is_some_and(|s| s.id == card.id && s.info.picture.is_some())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Input;
    use std::time::{Duration, Instant};

    #[test]
    fn show_uses_the_previously_checked_handle_after_a_path_replacement() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("shown.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([37, 55, 111, 255])).save(&path)?;
        let allowed = File::open(&path)?;
        fs::rename(&path, temp.path().join("original.png"))?;
        fs::write(&path, b"unrelated")?;
        let preview = picture(&path, allowed)?;
        assert_eq!(&preview.rgba[..4], &[37, 55, 111, 255]);
        assert!(picture(&path, File::open(&path)?).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn offline_images_show_metadata_without_decoding_their_contents() -> anyhow::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows::{
            Win32::Storage::FileSystem::{FILE_ATTRIBUTE_OFFLINE, SetFileAttributesW},
            core::PCWSTR,
        };

        // Use a real local file with the offline bit and a decodable
        // payload. No cloud provider or user directory participates.
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("offline.png");
        image::RgbaImage::new(2, 2).save(&path)?;
        assert!(picture(&path, File::open(&path)?).is_ok());
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        // SAFETY: The buffer includes a terminator and remains alive
        // across the synchronous attribute update.
        unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), FILE_ATTRIBUTE_OFFLINE) }?;
        let decoded = inspect(&path, Kind::Photo).unwrap();
        assert_eq!(decoded.info.bytes, Some(fs::metadata(path)?.len()));
        assert!(decoded.tile.is_none() && decoded.info.picture.is_none());
        Ok(())
    }

    #[test]
    fn card_is_a_center_crop_and_details_retain_the_full_image() {
        let picture = image::RgbaImage::from_fn(240, 80, |x, _| {
            image::Rgba(if (80..160).contains(&x) {
                [0, 255, 0, 255]
            } else {
                [255, 0, 0, 255]
            })
        });
        let mut png = Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let mut info = Info::default();
        let tile = decode(png.into_inner(), &mut info).unwrap();
        assert_eq!(tile.len(), (SIDE * SIDE * 4) as usize);
        assert!(
            tile.as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [0, 255, 0, 255])
        );
        let full = info.picture.unwrap();
        assert_eq!(info.dimensions, Some((240, 80)));
        assert!(full.get_pixel(0, 0)[0] > 240);
        assert!(full.get_pixel(full.width() / 2, full.height() / 2)[1] > 240);
        assert!(decode(b"not a picture", &mut Info::default()).is_none());
    }

    #[test]
    fn reopening_drops_cached_pixels_and_waits_for_the_previous_decoder() {
        let mut input = Input::default();
        assert!(input.attach(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/afterglow.webp")));
        let id = input.files[0].id;
        let mut cards = [Card::new(0, 0, id, Kind::Photo, false)];
        // Hold a worker between starting a read and returning a result.
        // No thread timing or filesystem speed determines this ordering.
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(tx);
        let mut cache = Thumbnails {
            worker: Arc::downgrade(&tx),
            active: Some((id, rx)),
            ..Default::default()
        };
        cache.slots[0] = Some(Slot {
            id: id + 1,
            info: Info::default(),
        });
        cache.suspend();
        assert!(cache.slots.iter().all(Option::is_none));
        assert!(tx.send(Decoded::default()).is_err());
        cache.sync(&mut cards);
        cache.refresh(&mut cards, &input.files, |_, _| panic!("stale pixels"));
        assert!(cache.pending && cache.active.is_none());
        drop(tx);
        cache.refresh(&mut cards, &input.files, |_, _| {
            panic!("no previous result")
        });
        assert_eq!(cache.active.as_ref().unwrap().0, id);
    }

    #[test]
    fn an_old_result_cannot_populate_a_new_draft_with_the_same_path() {
        let mut input = Input::default();
        // Keep the real file read, including the path-reuse race, when a
        // test executable runs on a different machine from its compiler.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("afterglow.webp");
        fs::write(&path, include_bytes!("../assets/afterglow.webp")).unwrap();
        let mut cache = Thumbnails::default();
        assert!(input.attach(path.clone()));
        let first = input.files[0].id;
        let mut old = [Card::new(0, 0, first, Kind::Photo, false)];
        cache.sync(&mut old);
        cache.refresh(&mut old, &input.files, |_, _| panic!("no job has finished"));
        assert!(cache.active.is_some());
        input.activate(true).unwrap();
        assert!(input.attach(path));
        let second = input.files[0].id;
        assert_ne!(first, second);
        let mut cards = [Card::new(0, 0, second, Kind::Photo, false)];
        cache.sync(&mut cards);
        let start = Instant::now();
        let mut uploads = 0;
        while cache.pending {
            assert!(start.elapsed() < Duration::from_secs(8));
            cache.refresh(&mut cards, &input.files, |_, _| uploads += 1);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(uploads, 1);
        assert!(cache.info(first).is_none());
        assert!(cache.info(second).unwrap().picture.is_some());
        assert_eq!(cards[0].photo, Some(0));
        cache.sync(&mut []);
        assert!(cache.info(second).is_none());
    }
}
