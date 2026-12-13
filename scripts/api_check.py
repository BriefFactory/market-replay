"""Exercise the real local HTTP boundary. Uses a dedicated owned ephemeral server."""
import http.client
import argparse
import json
from pathlib import Path
import socket
import subprocess
import time

from research_bridge import BINARY, ROOT


def call(port,method,path,body=None,headers=None):
    client=http.client.HTTPConnection('127.0.0.1',port,timeout=20)
    if body is not None and not isinstance(body,(bytes,str)):
        body=json.dumps(body)
    header={'Content-Type':'application/json'} if body is not None else {}
    header.update(headers or {})
    try:
        client.request(method,path,body=body,headers=header)
        response=client.getresponse()
        return response.status,dict(response.getheaders()),response.read()
    finally:client.close()


def main():
    output=ROOT/'local-results'/'v0.2'
    output.mkdir(parents=True,exist_ok=True)
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,default=output/'api-check.json')
    receipt=parser.parse_args().output
    if receipt.exists():raise FileExistsError(receipt)
    child=subprocess.Popen([str(BINARY),'serve','--port','0'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    try:
        startup=json.loads(child.stdout.readline())
        port=int(startup['listening'].rsplit(':',1)[1])
        assert startup['pid']==child.pid and startup['local_only']
        status,headers,raw=call(port,'GET','/api/health')
        assert status==200 and json.loads(raw)['max_active_jobs']==1
        assert headers['cache-control']=='no-store' and "frame-ancestors 'none'" in headers['content-security-policy']
        status,_,raw=call(port,'GET','/api/demo');assert status==200
        demo=json.loads(raw)
        status,_,raw=call(port,'POST','/api/batch',demo);assert status==200
        report=json.loads(raw)
        assert report['input_passes']==1 and len(report['scenarios'])==6
        assert report['scenarios'][1]['result']['gross_notional']=='4.94'
        assert report['scenarios'][3]['result']['gross_notional']=='100.8'
        assert report['scenarios'][4]['result']['unfilled']=='0.8'
        assert report['scenarios'][5]['result']['status']=='unknown'
        assert call(port,'POST','/api/batch',demo,{'Origin':'https://other.example'})[0]==403
        assert call(port,'GET','/',headers={'Host':'other.example'})[0]==403
        assert call(port,'GET','/',headers={'Sec-Fetch-Site':'cross-site'})[0]==403
        assert call(port,'POST','/api/batch',demo,{'Content-Type':'text/plain'})[0]==415
        assert call(port,'POST','/api/batch',b'{"requests":[],"requests":[]}')[0]==400
        assert call(port,'POST','/api/batch',{'path':'C:/private','requests':[]})[0]==400
        assert call(port,'POST','/api/batch',{'tape':demo['tape'],'requests':demo['requests']*6})[0]==400
        assert call(port,'POST','/api/batch',{'tape':'{}','requests':demo['requests']})[0]==422
        assert call(port,'GET','/api/batch')[0]==405
        # An unfinished upload holds the admission lease before body buffering.
        with socket.create_connection(('127.0.0.1',port),timeout=5) as held:
            held.sendall(f'POST /api/batch HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n{{'.encode())
            time.sleep(.1)
            assert call(port,'POST','/api/batch',demo)[0]==429
            assert call(port,'GET','/api/health')[0]==200
        time.sleep(.1)
        assert call(port,'POST','/api/batch',demo)[0]==200
        with socket.create_connection(('127.0.0.1',port),timeout=5) as oversized:
            oversized.sendall(f'POST /api/batch HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {8*1024*1024+1}\r\nConnection: close\r\n\r\n'.encode())
            response=oversized.recv(4096)
            assert b' 413 ' in response,response
        assert call(port,'GET','/')[0]==200
        assert call(port,'GET','/app.js')[0]==200
        record={'status':'PASS','owned_pid':child.pid,'port':port,'scenario_count':6,'checks':[
            'real API/core result equivalence','partial and unknown retained','no-store/CSP headers','Host/origin/fetch-site rejection',
            'JSON content type','duplicate and unknown fields','scenario/body limits','invalid tape422','method405',
            'busy429 before body buffering','health responsive while busy','slot released after aborted upload','embedded UI assets'],
            'new_source_calls':0,'financial_runs':0}
        with receipt.open('x',encoding='utf-8') as file:json.dump(record,file,indent=2)
        print(json.dumps(record))
    finally:
        child.terminate()
        child.communicate(timeout=10)


if __name__=='__main__':main()
