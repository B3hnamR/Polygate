import {verifyNetwork} from './network-contract';
import {verifyRefusals} from './refusal-contract';
import {verifyChat} from './chat-contract';
import {verifyPages} from './page-contract';
import {resolve} from 'node:path';
import {desktopLibrary} from '../backend/native-library';
import {vaultClient} from '../backend/storage/native-vault';
import {verifyVaultWriter} from './vault-contract';

if(!process.argv[2])throw Error('Supply the built PolyGate vault library path');
const library=resolve(process.argv[2]);
const bindings=desktopLibrary(library);
verifyNetwork(bindings.pickRoute);
verifyPages(bindings.locatePage);
verifyChat(bindings.encodeChat,bindings.chatLimit);
verifyRefusals(bindings.classifyRefusal);
verifyVaultWriter((root,key)=>vaultClient(root,key,bindings.commit));
console.log('Verified Rust route selection, chat requests, output limits, refusals, catalog pages, saves, rollback, key mismatch, tamper rejection and recovery.');
