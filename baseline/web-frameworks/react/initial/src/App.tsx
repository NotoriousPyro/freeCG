import React from 'react';
import { Route, Routes } from 'react-router-dom';
import { Home } from './views/Home';
import About from './views/About';
import { useSession } from './hooks/useSession';

// <Route path="/commented" element={<Home/>}/>
export function App() {
  const session = useSession();
  return (
    <Routes>
      <Route index element={<Home />} />
      <Route path="/home" element={<Home />} />
      <Route
        path="/about"
        element={<About />}
      />
      <Route path="/session" element={<SessionPanel id={session} />} />
      <Route path="/old" component={Home} />
      <Route path="/missing" element={<Nowhere />} />
    </Routes>
  );
}

function SessionPanel({ id }: { id: string }) { return <b>{id}</b>; }
const docs = `<Route path="/quoted" element={<Home/>}/>`;
