// The same module runs in the page and in a dedicated module worker. Only File
// handles cross the boundary. The worker never gets a project or command session.
const selected = new Map();
let next = 0, worker, pending, idle;
export function selectFile(key, file) {
    const id = ++next;
    selected.set(id, { key, id, file });
    return id;
}

// Release exactly this selection, even if a newer pick used the same parameter.
export function releaseFile(id) { selected.delete(id); }

function stop(reason) {
    clearTimeout(idle);
    worker?.terminate();
    worker = undefined;
    pending?.reject(reason);
    pending = undefined;
}
export function cancel() { stop("Cancelled"); }

export async function dispatch(packet, handles, progress, module) {
    if (pending) throw new Error("A tool is already running");
    const files = new Map();
    for (const [key, id] of JSON.parse(handles)) {
        const entry = selected.get(id);
        if (entry?.key !== key) throw new Error("Choose the input files again");
        files.set(key, entry);
    }
    clearTimeout(idle);
    const starting = !worker;
    if (starting) {
        const w = new Worker(import.meta.url, { type: "module" });
        worker = w;
        w.onerror = e => { if (worker === w) stop(e.message || "Unable to start analysis worker"); };
        w.onmessageerror = () => { if (worker === w) stop("Cannot read worker response"); };
        w.onmessage = ({data}) => {
            if (worker !== w || !pending) return;
            if (data.progress) return pending.progress(data.progress);
            if (data.error !== undefined) return stop(data.error);
            pending.resolve(data.output);
            pending = undefined;
            idle = setTimeout(() => stop(), 300000);
        };
    }
    return new Promise((resolve, reject) => {
        pending = { resolve, reject, progress };
        try {
            // Share compiled code on startup. Each worker still gets its own memory.
            const job = {bundle: window.rustgisWorkerBundle, packet, files};
            if (starting && module) {
                try {
                    worker.postMessage({...job, module}, [packet.buffer]);
                    return;
                } catch (e) {
                    // A browser that cannot clone modules can still load the bundle by URL.
                    if (e.name !== "DataCloneError") throw e;
                }
            }
            worker.postMessage(job, [packet.buffer]);
        } catch (error) { stop(String(error)); }
    });
}

let files, reader, bindings;
export function lookup(key, name) {
    const entry = files.get(key);
    if (!entry || entry.file.name.trim() !== name) return undefined;
    return [entry.id, entry.file.size];
}
export function block(key, offset, count) {
    const {file} = files.get(key);
    const end = Math.min(file.size, offset + count);
    const bytes = reader.readAsArrayBuffer(file.slice(offset, end));
    if (bytes.byteLength !== end - offset) throw new Error("Incomplete file read");
    self.postMessage({progress: file.name + " " + Math.floor(100 * end / file.size) + "%"});
    return new Uint8Array(bytes);
}

if (typeof WorkerGlobalScope !== "undefined" && self instanceof DedicatedWorkerGlobalScope) {
    self.onmessage = async ({data}) => {
        try {
            if (!bindings) {
                const [js, wasm] = data.bundle;
                bindings = await import(js);
                await bindings.default({module_or_path: data.module ?? wasm});
                reader = new FileReaderSync();
            }
            files = data.files;
            const output = bindings.executeAnalysis(data.packet);
            self.postMessage({output}, [output.buffer]);
        } catch (error) {
            self.postMessage({error: String(error)});
        } finally {
            files = undefined;
        }
    };
}
