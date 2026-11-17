"""Regenerate owned progressive JPEG fixtures; optional Pillow producer only.

The server, Cargo tests and offline runtime do not require Python/Pillow.
"""
import hashlib
import json
from pathlib import Path
import PIL
from PIL import Image

if __name__ == '__main__':
    directory = Path(__file__).resolve().parent
    records = []
    for mode, color in [('RGB', (255, 0, 0)), ('CMYK', (0, 255, 255, 0))]:
        path = directory / ('progressive-' + mode.lower() + '.jpg')
        image = Image.new(mode, (16, 8), color)
        image.save(path, format='JPEG', quality=90, progressive=True, subsampling=0, optimize=False)
        records.append({'file':path.name, 'sha256':hashlib.sha256(path.read_bytes()).hexdigest(),
                        'mode':mode, 'width':16, 'height':8, 'uniform_source_pixel':color})
    (directory/'manifest.json').write_text(json.dumps({'producer':'Pillow '+PIL.__version__,
        'license':'Project generated synthetic pixels; MIT OR Apache-2.0',
        'encoding':{'quality':90,'progressive':True,'subsampling':0,'optimize':False},
        'fixtures':records},indent=2)+'\n')
