import {expect, test} from 'bun:test';
import {accountImportEndpoint} from '../src/account-import';

test('Copy All uses bulk import even on one line or with just one account',()=>{
  const bundle={format:'autozcoder-accounts',version:1,accounts:[{}]};
  expect(accountImportEndpoint(JSON.stringify(bundle))).toBe('/admin/zai/import-bulk');
  expect(accountImportEndpoint('  '+JSON.stringify(bundle)+'  ')).toBe('/admin/zai/import-bulk');
  expect(accountImportEndpoint('[]')).toBe('/admin/zai/import-bulk');
  expect(accountImportEndpoint('one\ntwo')).toBe('/admin/zai/import-bulk');
});
test('single imports stay single unless bulk was explicitly requested',()=>{
  const single=JSON.stringify({format:'autozcoder-account',version:1},null,2);
  expect(accountImportEndpoint(single)).toBe('/admin/zai/import');
  expect(accountImportEndpoint('one')).toBe('/admin/zai/import');
  expect(accountImportEndpoint(single,true)).toBe('/admin/zai/import-bulk');
});
