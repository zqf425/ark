export const id = 'ae4b7251-acd6-4d12-b364-bd18c19d850e'
export const ss = 'ss://' + btoa('aes-256-gcm:secret!') + '@cdn.example.org:5388#US'
export const trojan = 'trojan://abc%23%40@edge.example.org:443?sni=origin.example.org#SG'
export const vless = 'vless://' + id +
  '@example.org:443?security=tls&type=ws&path=%2Fapi&host=ws.example.org&encryption=none#日本'
export const vmess = 'vmess://' + btoa(JSON.stringify({
  v: '2', ps: 'DE', add: 'edge.example.org', port: '8443', id, aid: '0',
  scy: 'auto', net: 'tcp', type: 'none', tls: 'tls'
}))

export const subscription = [ss, trojan, vless, vmess].join('\n')
