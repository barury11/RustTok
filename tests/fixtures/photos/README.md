# Synthetic WIC fixtures

These small images are generated test data, not TikTok posts or user photos.
`alpha.png` exercises premultiplied alpha; `large.png` exercises downscaling;
`orientation.jpg` is a synthetic JPEG whose EXIF orientation is varied by the
test; `oversized.png` verifies rejection before an oversized pixel allocation.
They are compiled into native decoder tests and are not included in release
packages. Live public-photo observations use separate HTTPS probes and reports.
