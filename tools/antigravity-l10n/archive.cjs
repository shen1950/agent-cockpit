// Read packed members by the offsets in Electron's ASAR header. External files
// stay in app.asar.unpacked and keep their original metadata.
const fs = require('node:fs');
const crypto = require('node:crypto');

function readAt(fd, offset, size) {
    const data = Buffer.alloc(size);
    for (let n = 0; n < size;) {
        const count = fs.readSync(fd, data, n, size - n, offset + n);
        if (!count) throw new Error('app.asar 文件不完整');
        n += count;
    }
    return data;
}

function withArchive(file, fn) {
    const fd = fs.openSync(file, 'r');
    try {
        const size = fs.fstatSync(fd).size;
        const prefix = readAt(fd, 0, 16);
        const base = 8 + prefix.readUInt32LE(4);
        const length = prefix.readUInt32LE(12);
        if (length > 32 * 1024 * 1024 || 16 + length > base || base > size)
            throw new Error('无法读取 app.asar 目录');
        const header = JSON.parse(readAt(fd, 16, length).toString('utf8'));
        function read(entry) {
            if (!entry || entry.unpacked || !/^\d+$/.test(entry.offset))
                throw new Error('当前安装包缺少所需的内置文件');
            const start = base + Number(entry.offset);
            if (!Number.isSafeInteger(start) || !Number.isSafeInteger(entry.size) ||
                entry.size < 0 || start + entry.size > size) throw new Error('app.asar 文件位置无效');
            return readAt(fd, start, entry.size);
        }
        return fn({ header, read, payload: () => readAt(fd, base, size - base) });
    } finally {
        fs.closeSync(fd);
    }
}

function writePatchedArchive(file, archive, scripts) {
    const body = archive.payload();
    const parts = [body];
    let offset = body.length;
    for (const [name, source] of Object.entries(scripts)) {
        const entry = archive.header.files.dist.files[name];
        const data = Buffer.from(source);
        entry.offset = String(offset);
        entry.size = data.length;
        if (entry.integrity) {
            const { algorithm, blockSize } = entry.integrity;
            if (algorithm !== 'SHA256' || !Number.isSafeInteger(blockSize) || blockSize <= 0)
                throw new Error('当前安装包使用未知的文件校验格式');
            const hash = value => crypto.createHash('sha256').update(value).digest('hex');
            entry.integrity.hash = hash(data);
            entry.integrity.blocks = [];
            for (let i = 0; i < data.length; i += blockSize)
                entry.integrity.blocks.push(hash(data.subarray(i, i + blockSize)));
        }
        parts.push(data);
        offset += data.length;
    }
    const json = Buffer.from(JSON.stringify(archive.header));
    const padded = Math.ceil(json.length / 4) * 4;
    const prefix = Buffer.alloc(16 + padded);
    prefix.writeUInt32LE(4, 0);
    prefix.writeUInt32LE(8 + padded, 4);
    prefix.writeUInt32LE(4 + padded, 8);
    prefix.writeUInt32LE(json.length, 12);
    json.copy(prefix, 16);
    fs.writeFileSync(file, Buffer.concat([prefix, ...parts]), { flag: 'wx' });
}

module.exports = { withArchive, writePatchedArchive };
