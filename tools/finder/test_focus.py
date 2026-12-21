"""No PyTorch or photo library required."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from teach_finder import repeat_misses


class FocusTests(unittest.TestCase):
    def test_extra_draw_only_for_missed_training_box(self):
        with TemporaryDirectory() as root:
            ds = Path(root)
            for side in ("train", "tune", "test"):
                images, labels = ds / "images" / side, ds / "labels" / side
                images.mkdir(parents=True)
                labels.mkdir(parents=True)
                for name in ("found", "miss"):
                    (images / (name + ".jpg")).write_bytes(b"pixels")
                    (labels / (name + ".txt")).write_text("0 0.3 0.5 0.2 0.1")

            def predict(img):
                self.assertEqual(img.parent.name, "train")
                return [[0.3, 0.5, 0.2, 0.1]] if img.stem == "found" else []

            for _ in range(2):
                self.assertEqual(repeat_misses(ds, predict), 1)
            self.assertEqual(sorted(p.name for p in ds.rglob("repeat.*")),
                             ["repeat.miss.jpg", "repeat.miss.txt"])


if __name__ == "__main__":
    unittest.main()
