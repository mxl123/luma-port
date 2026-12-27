// Optional asset regeneration only. Builds use the checked-in icon sets and PNGs.
// Run with @resvg/resvg-js 2.6.2 (see docs/build.md).
const { Resvg } = require('@resvg/resvg-js')
const { readFileSync, writeFileSync } = require('node:fs')
const { join } = require('node:path')

const root = join(__dirname, '..', 'assets', 'brand')
const svg = name => readFileSync(join(root, name + '.svg'), 'utf8')
const save = (name, data) => writeFileSync(join(root, name), data)
const render = (source, width) => new Resvg(source, {
    fitTo: { mode: 'width', value: width }
}).render()
const mark = svg('mark')
save('icon.png', render(mark, 256).asPng())
save('toolbar.png', render(mark, 64).asPng())
save('handset.png', render(svg('handset'), 432).asPng())

// Give the Dock its own transparent margin. Keep the Windows taskbar glyph large.
function chunk(type, data) {
    const header = Buffer.alloc(8)
    header.write(type, 0, 4, 'ascii')
    header.writeUInt32BE(data.length + 8, 4)
    return Buffer.concat([header, data])
}
const mac = mark.replace('viewBox="0 0 256 256"', 'viewBox="-28 -28 312 312"')
const scales = { icp4: 16, icp5: 32, icp6: 64, ic07: 128, ic08: 256, ic09: 512, ic10: 1024,
    ic11: 32, ic12: 64, ic13: 256, ic14: 512 }
save('LumaPort.icns', chunk('icns', Buffer.concat(Object.entries(scales)
    .map(([type, size]) => chunk(type, render(mac, size).asPng())))))

// Classic bottom-up BGRA bitmaps and a 32-bit aligned transparency mask for
// small sizes. Use PNG for larger sizes on modern Windows.
function bitmap(image) {
    const size = image.width
    const row = Math.ceil(size / 32) * 4
    const mask = 40 + size * size * 4
    const buf = Buffer.alloc(mask + size * row)
    buf.writeUInt32LE(40)
    buf.writeUInt32LE(size, 4)
    buf.writeUInt32LE(size * 2, 8)
    buf.writeUInt16LE(1, 12)
    buf.writeUInt16LE(32, 14)
    buf.writeUInt32LE(mask - 40, 20)
    const pixels = image.pixels
    for (let y = 0; y < size; y++) {
        for (let x = 0; x < size; x++) {
            const from = 4 * ((size - y - 1) * size + x)
            const to = 40 + 4 * (y * size + x)
            const alpha = pixels[from + 3]
            if (!alpha) {
                buf[mask + row * y + (x >> 3)] |= 128 >> (x & 7)
                continue
            }
            // The renderer gives premultiplied RGBA. An ICO DIB stores straight alpha.
            for (let c = 0; c < 3; c++) {
                buf[to + c] = Math.min(255, Math.round(pixels[from + 2 - c] * 255 / alpha))
            }
            buf[to + 3] = alpha
        }
    }
    return buf
}
const sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
const dir = Buffer.alloc(6 + 16 * sizes.length)
dir.writeUInt16LE(1, 2)
dir.writeUInt16LE(sizes.length, 4)
let offset = dir.length
const entries = sizes.map((size, index) => {
    const image = render(mark, size)
    const data = size <= 64 ? bitmap(image) : image.asPng()
    const pos = 6 + 16 * index
    dir[pos] = dir[pos + 1] = size & 255
    dir.writeUInt16LE(1, pos + 4)
    dir.writeUInt16LE(32, pos + 6)
    dir.writeUInt32LE(data.length, pos + 8)
    dir.writeUInt32LE(offset, pos + 12)
    offset += data.length
    return data
})
save('LumaPort.ico', Buffer.concat([dir, ...entries]))

// Only the opt-in debug layout fixture reads this synthetic input.
save('demo.png', render(svg('demo'), 860).asPng())
