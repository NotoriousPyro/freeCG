-- Copyright 2026 NotoriousPyro
--
-- Use of this source code is governed by an MIT-style
-- license that can be found in the LICENSE file or at
-- https://opensource.org/licenses/MIT.

-- | Writes what GHC 9.8 resolved, from the .hie files that `-fwrite-ide-info` makes.
-- judge.sh runs it, and `neutral.py haskell` reads the result. Columns are split by tabs:
--
-- > F  hie-file  source  unit  module
-- > U  line column end-line end-column  contexts  M  name of a module
-- > U  line column end-line end-column  contexts  E|I  space name  unit module  file line column end-line end-column
--
-- `E` is a name of a module and `I` one inside of a declaration. A name without a place
-- in the source has `-` for its file.
module Main (main) where

import Data.List (intercalate)
import qualified Data.Map as Map
import qualified Data.Set as Set
import GHC.Data.FastString (unpackFS)
import GHC.Iface.Ext.Binary (hie_file_result, readHieFile)
import GHC.Iface.Ext.Types
import GHC.Types.Name
import GHC.Types.Name.Cache (initNameCache)
import GHC.Types.SrcLoc
import GHC.Unit.Module (moduleName, moduleNameString, moduleUnit)
import GHC.Unit.Types (unitString)
import System.Environment (getArgs)
import System.IO

main :: IO ()
main = do
  out : files <- getArgs
  withFile out WriteMode $ \h -> do
    hSetEncoding h utf8
    mapM_ (dump h) files

dump :: Handle -> FilePath -> IO ()
dump h path = do
  names <- initNameCache 'z' []
  hie <- hie_file_result <$> readHieFile names path
  let m = hie_module hie
      row = hPutStrLn h . intercalate "\t"
  row ["F", path, hie_hs_file hie, unitString (moduleUnit m), moduleNameString (moduleName m)]
  mapM_ (mapM_ row . visit) (Map.elems (getAsts (hie_asts hie)))

visit :: HieAST a -> [[String]]
visit node = own ++ concatMap visit (nodeChildren node)
  where
    own =
      [ "U" : place (nodeSpan node) ++ [contexts details] ++ either (\m -> ["M", moduleNameString m]) name ident
      | (SourceInfo, info) <- Map.toList (getSourcedNodeInfo (sourcedNodeInfo node))
      , (ident, details) <- Map.toList (nodeIdentifiers info)
      ]

place :: RealSrcSpan -> [String]
place s = map show [srcSpanStartLine s, srcSpanStartCol s, srcSpanEndLine s, srcSpanEndCol s]

name :: Name -> [String]
name n = [if isExternalName n then "E" else "I", space, occNameString occ] ++ home ++ at
  where
    occ = nameOccName n
    space
      | isVarOcc occ = "var"
      | isDataOcc occ = "data"
      | isTvOcc occ = "tv"
      | isTcOcc occ = "tc"
      | otherwise = "field"
    home = case nameModule_maybe n of
      Just m -> [unitString (moduleUnit m), moduleNameString (moduleName m)]
      Nothing -> ["-", "-"]
    at = case nameSrcSpan n of
      RealSrcSpan s _ -> unpackFS (srcSpanFile s) : place s
      _ -> ["-", "0", "0", "0", "0"]

contexts :: IdentifierDetails a -> String
contexts d = case map context (Set.toList (identInfo d)) of
  [] -> "-"
  all' -> intercalate "," all'

context :: ContextInfo -> String
context c = case c of
  Use -> "Use"
  MatchBind -> "Match"
  IEThing Import -> "Import"
  IEThing ImportAs -> "ImportAs"
  IEThing ImportHiding -> "Hiding"
  IEThing Export -> "Export"
  TyDecl -> "Sig"
  ValBind RegularBind _ _ -> "Bind"
  ValBind InstanceBind _ _ -> "Instance"
  PatternBind {} -> "Pattern"
  ClassTyDecl _ -> "Method"
  Decl _ _ -> "Decl"
  TyVarBind _ _ -> "TyVar"
  RecField RecFieldDecl _ -> "Field"
  RecField _ _ -> "Record"
  EvidenceVarBind {} -> "Evidence"
  EvidenceVarUse -> "Evidence"
