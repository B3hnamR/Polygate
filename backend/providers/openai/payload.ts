export type ChatEncoder=(input:Buffer,output:Buffer)=>number;

export function chatPayload(model:string,body:Record<string,unknown>,encode?:ChatEncoder){
  if(!encode)return JSON.stringify({...body,model,stream:true});
  // Serialize only the chat fields. Routing credentials stay in the transport.
  const input=Buffer.from(JSON.stringify([model,body]));
  // The formatter replaces two fields or adds their keys and stream:true.
  const output=Buffer.alloc(input.length+64);
  const length=encode(input,output);
  if(!Number.isSafeInteger(length)||length<2||length>output.length||
     output[0]!==123||output[length-1]!==125){
    throw Error('Compatible chat conversion failed');
  }
  return output.toString('utf8',0,length);
}
