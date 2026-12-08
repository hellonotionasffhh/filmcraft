import { createHash } from 'node:crypto';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import separate from '@audio/neural-separate';
import { load } from '@audio/neural-runtime';

const SR=44100, MAX_SECONDS=100;
const SHA='d876c92d224f5d8cd2207d528b23369da895a6de71fb24132416fcb16f9f8424';
const weights=fileURLToPath(new URL('./models/',import.meta.url));
const formatGuid='0300000000001000800000aa00389b71';
const pcmGuid='0100000000001000800000aa00389b71';
function readWav(buf) {
  if (buf.length<44 || buf.toString('ascii',0,4)!=='RIFF' || buf.toString('ascii',8,12)!=='WAVE' || buf.readUInt32LE(4)+8!==buf.length) throw Error('Expected a complete RIFF WAV');
  let fmt=null, data=null;
  for(let at=12;at+8<=buf.length;) {
    const name=buf.toString('ascii',at,at+4), n=buf.readUInt32LE(at+4), pos=at+8;
    if(pos+n>buf.length) throw Error('Truncated WAV chunk');
    if(name==='fmt ') {
      if(n<16||fmt) throw Error('Bad or repeated WAV format');
      let tag=buf.readUInt16LE(pos), bits=buf.readUInt16LE(pos+14);
      if(tag===65534 && n>=40) {
        const guid=buf.toString('hex',pos+24,pos+40);
        tag=guid===formatGuid ? 3 : guid===pcmGuid ? 1 : 0;
      }
      const bytes=bits/8;
      if(buf.readUInt16LE(pos+2)!==2 || buf.readUInt32LE(pos+4)!==SR || buf.readUInt16LE(pos+12)!==2*bytes ||
        !((tag===3&&bits===32)||(tag===1&&bits===16))) throw Error('Expected stereo 44.1 kHz float32 or PCM16 WAV');
      fmt={tag,bytes};
    }
    if(name==='data') {
      if(data) throw Error('Repeated WAV data');
      data=buf.subarray(pos,pos+n);
    }
    at=pos+n+(n&1);
  }
  if(!fmt || !data || !data.length || data.length%(2*fmt.bytes)) throw Error('Missing or malformed WAV data');
  const n=data.length/(2*fmt.bytes);
  if(n>MAX_SECONDS*SR) throw Error('Input clip exceeds one bounded chunk');
  const channels=[new Float32Array(n),new Float32Array(n)];
  for(let i=0;i<n;i++) for(let c=0;c<2;c++) {
    const p=(2*i+c)*fmt.bytes;
    const x=fmt.tag===3 ? data.readFloatLE(p) : data.readInt16LE(p)/32768;
    if(!Number.isFinite(x)) throw Error('Non-finite input audio sample');
    channels[c][i]=x;
  }
  return channels;
}
function writeWav(ch,n) {
  if(ch?.length!==2 || ch.some(x=>x.length!==n)) throw Error('Unexpected separated track duration or channels');
  const b=Buffer.allocUnsafe(44+n*8);
  b.write('RIFF',0); b.writeUInt32LE(36+n*8,4); b.write('WAVEfmt ',8);
  b.writeUInt32LE(16,16); b.writeUInt16LE(3,20); b.writeUInt16LE(2,22);
  b.writeUInt32LE(SR,24); b.writeUInt32LE(SR*8,28); b.writeUInt16LE(8,32);
  b.writeUInt16LE(32,34); b.write('data',36); b.writeUInt32LE(n*8,40);
  for(let i=0;i<n;i++) for(let c=0;c<2;c++) {
    const x=ch[c][i];
    if(!Number.isFinite(x)) throw Error('Non-finite separated audio sample');
    b.writeFloatLE(x,44+(2*i+c)*4);
  }
  return b;
}
async function main() {
  const [inFile, outputDir, threadArg='2', ...rest]=process.argv.slice(2);
  const threads=Number(threadArg);
  if(!inFile||!outputDir||rest.length||!Number.isInteger(threads)||threads<1||threads>4)
    throw Error('Usage: node mrx-sidecar.mjs INPUT.wav NEW_OUTPUT_DIRECTORY [THREADS: 1..4]');
  const model=await readFile(join(weights,'mrx','mrx.int8.onnx'));
  if(createHash('sha256').update(model).digest('hex')!==SHA) throw Error('Bad local MRX model SHA-256');
  const fi=await import('node:fs/promises').then(m=>m.stat(inFile));
  if(!fi.isFile()||fi.size>MAX_SECONDS*SR*8+65536) throw Error('Input is not a bounded WAV chunk');
  const channels=readWav(await readFile(inFile));
  // Fail closed if library code unexpectedly attempts a network model fetch.
  globalThis.fetch=async()=>{throw Error('Network fetch disabled in MRX sidecar');};
  const {stems,sampleRate}=await separate(channels,{
    model:'mrx',weights, sampleRate:SR,device:'node',chunk:6,overlap:1,
    session:() => load(model,{
      backend:'node',executionProviders:['cpu'],
      sessionOptions:{intraOpNumThreads:threads,interOpNumThreads:1,enableCpuMemArena:false,enableMemPattern:false}
    })
  });
  if(sampleRate!==SR) throw Error('Unexpected on-disk sample rate');
  await mkdir(outputDir); // Only an empty, newly owned job output location.
  const names=['dialogue','music','effects'];
  if(names.some(name=>stems[name]?.length!==2 || stems[name].some(ch=>ch.length!==channels[0].length)))
    throw Error('Unexpected separated track duration or channels');
  // Share half of the residual without forcing the entire estimation error into
  // a stem. No extra inference or allocation; reduce recombination error by 6 dB.
  for(let c=0;c<2;c++) {
    const d=stems.dialogue[c], m=stems.music[c], f=stems.effects[c];
    for(let i=0;i<channels[c].length;i++) {
      const correction=(channels[c][i]-d[i]-m[i]-f[i])/6;
      d[i]+=correction; m[i]+=correction; f[i]+=correction;
    }
  }
  for(const name of names)
    await writeFile(join(outputDir,name+'.wav'),writeWav(stems[name],channels[0].length),{flag:'wx'});
  console.log(JSON.stringify({model:'MRX',frames:channels[0].length,sampleRate:SR,files:['dialogue.wav','music.wav','effects.wav']}));
}
main().catch(err=>{console.error(err.message);process.exitCode=1;});
