import {expect,test} from 'bun:test';
import {workbuddySelection} from '../backend/providers/workbuddy/selection';
import {qwenSelection} from '../backend/providers/qwenwork/selection';
import {mergeManualIds} from '../backend/providers/openai/discovery';

const basic={id:'a',context_length:8192};
const variant={id:'b',paidVariantOf:'a'};
const rows=[basic,variant];

test('WorkBuddy requires explicit selection for paid variants',()=>{
  expect(workbuddySelection(rows)).toEqual([basic]);
  expect(workbuddySelection(rows,[])).toEqual([basic]);
  expect(workbuddySelection(rows,['b'])).toEqual([variant]);
  expect(workbuddySelection(rows,['unknown'])).toEqual([]);
});

test('QwenWork preserves provider order and metadata for selected IDs',()=>{
  expect(qwenSelection(rows,[])).toEqual(rows);
  expect(qwenSelection(rows,['b','a','b'])).toEqual(rows);
  expect(qwenSelection(rows,['a'])).toEqual([basic]);
});

test('compatible catalogs retain manual IDs once and preserve selected metadata',()=>{
  const config={selected:['a','c'],models:['a','b','b']};
  expect(mergeManualIds([...rows,'c'],config)).toEqual([basic,'c',{id:'b'}]);
  expect(mergeManualIds([],config)).toEqual([{id:'a'},{id:'b'}]);
});
