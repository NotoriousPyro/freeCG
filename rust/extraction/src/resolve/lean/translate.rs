// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Names of what `@[to_additive]` and `@[to_dual]` of Mathlib declare.
//!
//! The attributes make a second declaration whose name follows from the first by fixed
//! rules (`Mathlib/Tactic/Translate/GuessName.lean`): the words of the last part are replaced
//! one by one, and a few combinations are corrected. The word lists are those of Mathlib
//! (Apache-2.0), see LICENSE-mathlib.

use crate::files::FastMap;
use std::sync::LazyLock;

/// Words and what replaces them, with a dot between two new words.
const ADDITIVE: &str = "\
    one=Zero mul=Add smul=VAdd inv=Neg div=Sub sdiv=VSub prod=Sum hmul=HAdd hsmul=HVAdd \
    hdiv=HSub hpow=HSMul finprod=Finsum tprod=TSum pow=NSMul npow=NSMul zpow=ZSMul mabs=Abs \
    monoid=Add.Monoid submonoid=Add.Submonoid group=Add.Group subgroup=Add.Subgroup \
    semigroup=Add.Semigroup torsor=Add.Torsor magma=Add.Magma haar=Add.Haar prehaar=Add.Prehaar \
    unit=Add.Unit units=Add.Units cyclic=Add.Cyclic semigrp=Add.Semigrp grp=Add.Grp \
    commute=Add.Commute semiconj=Add.Semiconj conjugates=Add.Conjugates conj=Add.Conj \
    commutator=Add.Commutator rootable=Divisible zpowers=ZMultiples powers=Multiples \
    multipliable=Summable gpfree=APFree quantale=Add.Quantale square=Even mconv=Conv \
    irreducible=Add.Irreducible mlconvolution=LConvolution";

/// Names that the words alone get wrong.
const ADDITIVE_FIXES: &str = "\
    isCancelAdd=IsCancelAdd isLeftCancelAdd=IsLeftCancelAdd isRightCancelAdd=IsRightCancelAdd \
    cancelAdd=AddCancel leftCancelAdd=AddLeftCancel rightCancelAdd=AddRightCancel \
    cancelCommAdd=AddCancelComm commAdd=AddComm zero_le=Nonneg zeroLE=Nonneg zero_lt=Pos \
    zeroLT=Pos lezero=Nonpos le_zero=Nonpos ltzero=Neg lt_zero=Neg addAntidiagonal=Antidiagonal \
    addSingle=Single addSupport=Support addTSupport=TSupport addPointed=Pointed \
    addSpanning=Spanning addIndicator=Indicator isEven=Even isRegular=IsAddRegular \
    isLeftRegular=IsAddLeftRegular isRightRegular=IsAddRightRegular hasUniqueRoots=HasUniqueDiv \
    hasFundamentalDomain=HasAddFundamentalDomain quotientMeasure=AddQuotientMeasure \
    negFun=InvFun uniqueProds=UniqueSums orderOf=AddOrderOf zeroLePart=PosPart \
    leZeroPart=NegPart isScalarTower=VAddAssocClass isOfFinOrder=IsOfFinAddOrder \
    isCentralScalar=IsCentralVAdd function_addSemiconj=Function_semiconj \
    function_addCommute=Function_commute divisionAddMonoid=SubtractionMonoid \
    subNegAddMonoid=SubNegMonoid subNegZeroAddMonoid=SubNegZeroMonoid \
    modularCharacter=AddModularCharacter addShift=Shift addSubshift=Subshift \
    isQuotientCoveringMap=IsAddQuotientCoveringMap addExact=Exact isMonHom=IsAddMonHom \
    isPGroup=IsAddPGroup mapMon=MapAddMon monObj=AddMonObj isModHom=IsAddModHom \
    mapMod=MapAddMod modObj=AddModObj yonedaMon=YonedaAddMon conGen=AddConGen unoneD=unzeroD \
    unone=unzero";

/// Words and what replaces them, with a dot between two new words.
const DUAL: &str = "\
    top=Bot bot=Top untop=Unbot unbot=Untop inf=Sup sup=Inf inf₂=Sup₂ sup₂=Inf₂ sinf=SSup \
    ssup=SInf liminf=Limsup limsup=Liminf bliminf=Blimsup blimsup=Bliminf min=Max max=Min \
    min?=Max? max?=Min? argmin=Argmax argmax=Argmin minimum=Maximum maximum=Minimum \
    minimal=Maximal maximal=Minimal lower=Upper upper=Lower below=Above above=Below \
    least=Greatest greatest=Least glb=LUB lub=GLB cofinal=Coinitial coinitial=Cofinal succ=Pred \
    pred=Succ disjoint=Codisjoint codisjoint=Disjoint atom=Coatom coatom=Atom height=Coheight \
    coheight=Height atoms=Coatoms coatoms=Atoms atomic=Coatomic coatomic=Atomic \
    atomistic=Coatomistic coatomistic=Atomistic lfp=Gfp gfp=Lfp ioi=Iio iio=Ioi ici=Iic iic=Ici \
    ioc=Ico ico=Ioc next=Prev prev=Next heyting=Coheyting coheyting=Heyting frame=Coframe \
    coframe=Frame epigraph=Hypograph hypograph=Epigraph epi=Mono epimorphisms=Monomorphisms \
    monomorphisms=Epimorphisms terminal=Initial initial=Terminal precomp=Postcomp \
    postcomp=Precomp precompose=Postcompose postcompose=Precompose cone=Cocone cocone=Cone \
    cones=Cocones cocones=Cones fan=Cofan cofan=Fan limit=Colimit colimit=Limit lim=Colim \
    colim=Lim limits=Colimits colimits=Limits product=Coproduct coproduct=Product \
    products=Coproducts coproducts=Products diag=Codiag codiag=Diag pushout=Pullback \
    pullback=Pushout pushouts=Pullbacks pullbacks=Pushouts span=Cospan cospan=Span \
    kernel=Cokernel cokernel=Kernel kernels=Cokernels cokernels=Kernels fork=Cofork cofork=Fork \
    equalizer=Coequalizer coequalizer=Equalizer equalizers=Coequalizers coequalizers=Equalizers \
    equalizes=Coequalizes coequalizes=Equalizes unit=Counit counit=Unit monad=Comonad \
    comonad=Monad monadic=Comonadic comonadic=Monadic kleisli=Cokleisli cokleisli=Kleisli \
    section=Retraction retraction=Section ofπ=Ofι ofι=Ofπ functorπ=Functorι functorι=Functorπ \
    structured=Costructured costructured=Structured filtered=Cofiltered cofiltered=Filtered";

/// Names that the words alone get wrong.
const DUAL_FIXES: &str = "\
    wellFoundedLT=WellFoundedGT wellFoundedGT=WellFoundedLT nhdsLT=NhdsGT nhdsGT=NhdsLT \
    nhdsLE=NhdsGE nhdsGE=NhdsLE relIsoLT=RelIsoGT relIsoGT=RelIsoLT succColimit=SuccLimit \
    predColimit=PredLimit codirectedOrder=DirectedOrder directedOrder=CodirectedOrder \
    galoisInsertion=GaloisCoinsertion galoisCoinsertion=GaloisInsertion \
    leftOrdContinuous=RightOrdContinuous rightOrdContinuous=LeftOrdContinuous bihimp=SymmDiff \
    symmDiff=Bihimp isRightContinuous=IsLeftContinuous isLeftContinuous=IsRightContinuous \
    isCadlag=IsCaglad isCaglad=IsCadlag leftColim=RightLim rightColim=LeftLim \
    colimUnder=LimUnder convexOn=ConcaveOn concaveOn=ConvexOn quasiconvexOn=QuasiconcaveOn \
    quasiconcaveOn=QuasiconvexOn neTop=NeBot decidableSucc=DecidablePred ofSucc=OfPred \
    maximalAxioms=MinimalAxioms unitIso=CounitIso counitIso=UnitIso";

struct Dictionary {
    words: FastMap<&'static str, Vec<&'static str>>,
    fixes: FastMap<&'static str, &'static str>,
}

fn dictionary(words: &'static str, fixes: &'static str) -> Dictionary {
    let pairs = |list: &'static str| list.split_whitespace().filter_map(|p| p.split_once('='));
    Dictionary {
        words: pairs(words)
            .map(|(a, b)| (a, b.split('.').collect()))
            .collect(),
        fixes: pairs(fixes).collect(),
    }
}

static TABLES: LazyLock<[Dictionary; 2]> = LazyLock::new(|| {
    [
        dictionary(ADDITIVE, ADDITIVE_FIXES),
        dictionary(DUAL, DUAL_FIXES),
    ]
});

fn upper(text: &str) -> bool {
    text.starts_with(char::is_uppercase)
}

/// `InvHMulLE_ne` as `Inv`, `HMul`, `LE`, `_` and `ne`.
fn split(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars: Vec<char> = name.chars().collect();
    let mut at = 0;
    while at + 1 < chars.len() {
        let (now, next) = (chars[at], chars[at + 1]);
        let mut cut = None;
        if now == '_' || next == '_' {
            cut = Some(at + 1);
        } else if next.is_uppercase() {
            let own: String = chars[..=at].iter().collect();
            let rest: String = chars[at + 1..].iter().collect();
            // Names that end with a capital letter.
            cut = match own.as_str() {
                "LE" | "LT" | "GE" | "GT" | "WF" => Some(at + 1),
                "Coe" => ["TC", "T", "HTCT"]
                    .iter()
                    .find(|e| rest.starts_with(**e))
                    .map(|e| at + 1 + e.len()),
                _ => None,
            };
            if cut.is_none() && !now.is_uppercase() {
                cut = Some(at + 1);
            }
        }
        match cut {
            Some(cut) => {
                let rest = chars.split_off(cut);
                out.push(chars.into_iter().collect());
                chars = rest;
                at = 0;
            }
            None => at += 1,
        }
    }
    out.push(chars.into_iter().collect());
    out
}

/// Lower case for the capital letters at the start.
fn lowered(text: &str) -> String {
    let end = text.find(|c: char| !c.is_uppercase()).unwrap_or(text.len());
    text[..end].to_lowercase() + &text[end..]
}

fn like(model: &str, text: &str) -> String {
    if upper(model) {
        text.to_owned()
    } else {
        lowered(text)
    }
}

fn fixed(table: &Dictionary, words: &[String]) -> String {
    let mut out = String::new();
    let mut from = 0;
    'words: while from < words.len() {
        let mut text = String::new();
        for (at, word) in words.iter().enumerate().skip(from) {
            text.push_str(word);
            if word == "_" && upper(&text) {
                break;
            }
            if let Some(new) = table.fixes.get(lowered(&text).as_str()) {
                out.push_str(&like(&text, new));
                from = at + 1;
                continue 'words;
            }
        }
        out.push_str(&words[from]);
        from += 1;
    }
    out
}

/// The last part of the new name.
pub fn translated(name: &str, dual: bool, hints: &[(&str, &str)]) -> String {
    let table = &TABLES[usize::from(dual)];
    let part = |part: &str| {
        let mut words = Vec::new();
        for word in split(part) {
            let own = word.to_lowercase();
            if let Some((_, new)) = hints
                .iter()
                .rev()
                .find(|(old, _)| old.to_lowercase() == own)
            {
                words.push(like(&word, new));
                continue;
            }
            match table.words.get(own.as_str()) {
                Some(new) => {
                    words.push(like(&word, new[0]));
                    words.extend(new[1..].iter().map(|w| (*w).to_owned()));
                }
                None => words.push(word),
            }
        }
        fixed(table, &words)
    };
    name.split('\'').map(part).collect::<Vec<_>>().join("'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_rules_of_mathlib() {
        for (name, additive) in [
            ("mul_comm'", "add_comm'"),
            ("prod_mul_distrib", "sum_add_distrib"),
            ("one_le_mul", "nonneg_add"),
            ("CommMonoid", "AddCommMonoid"),
            ("mulSupport", "support"),
            ("HasMul.inv_div", "HasAdd.neg_sub"),
            ("map_zpow", "map_zsmul"),
            ("MulOneClass", "AddZeroClass"),
        ] {
            let new: Vec<_> = name.split('.').map(|p| translated(p, false, &[])).collect();
            assert_eq!(new.join("."), additive, "{name}");
        }
        assert_eq!(
            translated("isLUB_iff_le_top", true, &[]),
            "isGLB_iff_le_bot"
        );
        assert_eq!(translated("Ioc_subset", true, &[]), "Ico_subset");
        assert_eq!(
            translated("ChainComplex", true, &[("Chain", "Cochain")]),
            "CochainComplex"
        );
        assert_eq!(translated("WithBot", true, &[]), "WithTop");
    }
}
