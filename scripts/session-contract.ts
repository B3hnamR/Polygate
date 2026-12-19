import {strict as assert} from 'node:assert';
import {createHmac} from 'node:crypto';
import {issueSession,checkSession,type SessionBridge} from '../backend/dashboard/session';

export function verifySessions(bridge?:SessionBridge){
  for(const epoch of [0,1,123456]){
    const key=Buffer.alloc(32,7);
    const expires=1900000000000;
    const body=expires+'.'+epoch;
    const expected=body+'.'+createHmac('sha256',key).update(body).digest('hex');
    const value=issueSession(key,expires,epoch,bridge);
    assert.equal(value,expected);
    assert.equal(checkSession(key,expected,expires-1,epoch,bridge),true);
    assert.equal(checkSession(key,value,expires,epoch,bridge),false);
    assert.equal(checkSession(key,value,expires-1,epoch+1,bridge),false);
    assert.equal(checkSession(Buffer.alloc(32,8),value,expires-1,epoch,bridge),false);
    assert.equal(checkSession(key,value+'.extra',expires-1,epoch,bridge),false);
    assert.equal(checkSession(key,'0'+value,expires-1,epoch,bridge),false);
  }
}
