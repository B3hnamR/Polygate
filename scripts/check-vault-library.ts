import {resolve} from 'node:path';
import {desktopVault} from '../backend/storage/native-vault';
import {verifyVaultWriter} from './vault-contract';

if(!process.argv[2])throw Error('Supply the built PolyGate vault library path');
const library=resolve(process.argv[2]);
verifyVaultWriter((root,key)=>desktopVault(root,key,library));
console.log('Verified Rust saves, rollback, key mismatch, tamper rejection and recovery.');
